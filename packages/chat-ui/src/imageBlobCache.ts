import { useEffect, useMemo, useState } from "react";
import { decodeGeneratedPng } from "./generatedImage";

interface BlobCacheEntry {
  mimeType: string;
  data: string;
  url: string;
  bytes: number;
  width?: number;
  height?: number;
  refs: number;
  revoked: boolean;
}

const MAX_IDLE_ENTRIES = 24;
const MAX_IDLE_BYTES = 48 * 1024 * 1024;
// Small images (< ~36 KiB binary) decode synchronously as data: URLs with zero
// Blob IPC latency or handoff flicker; larger photos use ref-counted blob: URLs
// so multi-megabyte base64 strings never sit in DOM attributes.
const INLINE_DATA_URL_MAX_CHARS = 48 * 1024;

const activeEntries = new Set<BlobCacheEntry>();
const idleLru = new Map<BlobCacheEntry, number>();
let idleBytes = 0;
const ownerMap = new WeakMap<object, BlobCacheEntry>();
const retireListeners = new Set<() => void>();

function supportsBlobUrls(): boolean {
  return typeof URL !== "undefined" && typeof URL.createObjectURL === "function" && typeof Blob !== "undefined";
}

function decodeBase64Bytes(data: string): Uint8Array<ArrayBuffer> {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

function findMatchingEntry(mimeType: string, data: string): BlobCacheEntry | undefined {
  for (const entry of activeEntries) {
    if (!entry.revoked && entry.mimeType === mimeType && entry.data === data) return entry;
  }
  return undefined;
}

function retainEntry(entry: BlobCacheEntry): void {
  if (entry.revoked) return;
  if (entry.refs === 0 && idleLru.delete(entry)) {
    idleBytes -= entry.bytes;
  }
  entry.refs += 1;
}

function evictIdle(): void {
  while (idleLru.size > MAX_IDLE_ENTRIES || idleBytes > MAX_IDLE_BYTES) {
    const oldest = idleLru.keys().next();
    if (oldest.done) break;
    const entry = oldest.value;
    idleLru.delete(entry);
    idleBytes -= entry.bytes;
    activeEntries.delete(entry);
    if (!entry.revoked) {
      entry.revoked = true;
      URL.revokeObjectURL(entry.url);
    }
  }
}

function releaseEntry(entry: BlobCacheEntry): void {
  if (entry.revoked) return;
  entry.refs = Math.max(0, entry.refs - 1);
  if (entry.refs === 0 && activeEntries.has(entry) && !idleLru.has(entry)) {
    idleLru.set(entry, entry.bytes);
    idleBytes += entry.bytes;
    evictIdle();
  }
}

function getOrCreateAttachmentEntry(
  owner: object,
  mimeType: string,
  data: string,
): BlobCacheEntry | null {
  const byOwner = ownerMap.get(owner);
  if (byOwner && !byOwner.revoked && byOwner.mimeType === mimeType && byOwner.data === data) {
    return byOwner;
  }
  const matched = findMatchingEntry(mimeType, data);
  if (matched) {
    ownerMap.set(owner, matched);
    return matched;
  }
  try {
    const bytes = decodeBase64Bytes(data);
    const blob = new Blob([bytes], { type: mimeType });
    const url = URL.createObjectURL(blob);
    const entry: BlobCacheEntry = {
      mimeType,
      data,
      url,
      bytes: bytes.byteLength,
      refs: 0,
      revoked: false,
    };
    activeEntries.add(entry);
    ownerMap.set(owner, entry);
    // Start in idleLru with refs=0 so abandoned concurrent renders never leak;
    // mounted components call retainEntry() on commit.
    idleLru.set(entry, entry.bytes);
    idleBytes += entry.bytes;
    evictIdle();
    return entry;
  } catch {
    return null;
  }
}

/**
 * Revoke every cached image Blob URL immediately (e.g. on vault lock or
 * account change) so decrypted bytes never outlive the active session.
 */
export function clearImageBlobCache(): void {
  for (const entry of activeEntries) {
    if (!entry.revoked) {
      entry.revoked = true;
      if (supportsBlobUrls()) URL.revokeObjectURL(entry.url);
    }
  }
  activeEntries.clear();
  idleLru.clear();
  idleBytes = 0;
  for (const listener of retireListeners) listener();
}

/**
 * React hook returning a ref-counted `blob:` URL for an inline base64
 * attachment image instead of putting multi-MB `data:` URIs in the DOM.
 * Resolves synchronously on first render so draft-to-timeline handoffs keep
 * every frame painted with zero flicker.
 */
export function useImageBlobUrl(
  image: { mimeType: string; data: string } | null | undefined,
): string | undefined {
  const [generation, setGeneration] = useState(0);
  const resolved = useMemo(() => {
    void generation;
    if (!image) return null;
    if (!supportsBlobUrls() || image.data.length <= INLINE_DATA_URL_MAX_CHARS) {
      return { url: `data:${image.mimeType};base64,${image.data}`, entry: null as BlobCacheEntry | null };
    }
    const entry = getOrCreateAttachmentEntry(image, image.mimeType, image.data);
    if (!entry || entry.revoked) {
      return { url: `data:${image.mimeType};base64,${image.data}`, entry: null as BlobCacheEntry | null };
    }
    return { url: entry.url, entry };
  }, [image, image?.mimeType, image?.data, generation]);

  useEffect(() => {
    const entry = resolved?.entry;
    if (entry && !entry.revoked) retainEntry(entry);
    const onRetire = () => setGeneration((value) => value + 1);
    retireListeners.add(onRetire);
    return () => {
      retireListeners.delete(onRetire);
      if (entry) releaseEntry(entry);
    };
  }, [resolved]);

  return resolved?.url;
}

/**
 * Decode and cache a generated inline PNG into a ref-counted Blob URL so
 * hiding/showing or remounting tool cards never re-decodes multi-MB base64.
 */
export async function acquireGeneratedPngBlob(
  data: string,
  signal?: AbortSignal,
): Promise<{ url: string; width: number; height: number; release: () => void } | null> {
  if (!supportsBlobUrls()) return null;
  const existing = findMatchingEntry("image/png", data);
  if (existing && existing.width && existing.height) {
    retainEntry(existing);
    return {
      url: existing.url,
      width: existing.width,
      height: existing.height,
      release: () => releaseEntry(existing),
    };
  }
  const decoded = await decodeGeneratedPng(data, signal);
  if (!decoded || signal?.aborted) return null;
  const raced = findMatchingEntry("image/png", data);
  if (raced && raced.width && raced.height) {
    retainEntry(raced);
    return {
      url: raced.url,
      width: raced.width,
      height: raced.height,
      release: () => releaseEntry(raced),
    };
  }
  const url = URL.createObjectURL(decoded.blob);
  const entry: BlobCacheEntry = {
    mimeType: "image/png",
    data,
    url,
    bytes: decoded.blob.size,
    width: decoded.width,
    height: decoded.height,
    refs: 1,
    revoked: false,
  };
  activeEntries.add(entry);
  return {
    url,
    width: decoded.width,
    height: decoded.height,
    release: () => releaseEntry(entry),
  };
}
