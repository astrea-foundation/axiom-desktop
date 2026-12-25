import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { join } from "node:path";
import test from "node:test";
import type { BrowserWindow, ContextMenuParams, SaveDialogOptions } from "electron";
import { installPageContextMenu, pageContextMenu } from "../src/main/page-context-menu";

const textContext = {
  x: 123, y: 234,
  mediaType: "none", hasImageContents: false, srcURL: "", isEditable: false,
  selectionText: "Selected tool or thinking text",
  editFlags: { canCopy: true, canCut: false, canPaste: false, canSelectAll: true },
} as ContextMenuParams;

test("selected text gets native Copy and local images offer native copy and save", () => {
  const sent: string[] = [];
  const copies: [number, number][] = [];
  const contents = {
    copyImageAt: (x: number, y: number) => { copies.push([x, y]); },
    send: (channel: string) => { sent.push(channel); },
  };
  assert.deepEqual(pageContextMenu(textContext, contents), [{ role: "copy", enabled: true }]);
  for (const url of ["blob:file:///local-image", "data:image/png;base64,cG5n"]) {
    const items = pageContextMenu({ ...textContext, mediaType: "image", hasImageContents: true, srcURL: url, selectionText: "" }, contents);
    assert.deepEqual(items.map(item => item.label), ["Copy image", "Save image as…"]);
    Reflect.apply(items[0]!.click!, undefined, []);
    Reflect.apply(items[1]!.click!, undefined, []);
  }
  assert.deepEqual(copies, [[123, 234], [123, 234]]);
  assert.deepEqual(sent, ["page:save-image", "page:save-image"], "the page saves its own image, with its filename");
  for (const url of ["https://example.invalid/image.png", "file:///private/image.png", "javascript:alert(1)"]) {
    assert.deepEqual(pageContextMenu({ ...textContext, mediaType: "image", hasImageContents: true, srcURL: url, selectionText: "" }, contents), []);
  }
  assert.deepEqual(pageContextMenu({ ...textContext, mediaType: "image", hasImageContents: false, srcURL: "blob:file:///broken-image", selectionText: "" }, contents), []);
  const editable = pageContextMenu({ ...textContext, isEditable: true }, contents);
  assert.deepEqual(editable.filter(item => item.role).map(item => item.role), ["cut", "copy", "paste", "selectAll"]);
});

test("local image downloads keep the page's filename and remain scoped to their owning window", () => {
  const session = new EventEmitter();
  const contents = Object.assign(new EventEmitter(), { session, copyImageAt: () => {}, send: () => {} });
  const window = { webContents: contents } as unknown as BrowserWindow;
  const popups: unknown[] = [];
  installPageContextMenu(window, "/downloads", () => ({ popup: options => { popups.push(options); } }));
  contents.emit("context-menu", {}, textContext);
  assert.deepEqual(popups, [{ window }]);
  const options: SaveDialogOptions[] = [];
  const item = (url = "blob:file:///local-image", mime = "image/png", name = "holiday photo.png") => ({
    getURL: () => url, getMimeType: () => mime, getFilename: () => name, setSaveDialogOptions: (value: SaveDialogOptions) => options.push(value),
  });
  const downloads = [item(), item(), item(undefined, "image/jpeg", "holiday photo.png"), item(undefined, undefined, "../../secrets/.png"), item(undefined, undefined, "")];
  for (const download of downloads) session.emit("will-download", {}, download, contents);
  assert.deepEqual(options.map(option => option.defaultPath), [
    "holiday photo.png", "holiday photo.png", "holiday photo.jpg", ".png.png", "image.png",
  ].map(name => join("/downloads", name)));
  session.emit("will-download", {}, item(), new EventEmitter());
  session.emit("will-download", {}, item("https://example.invalid/image.png"), contents);
  session.emit("will-download", {}, item("blob:file:///text-file", "text/plain"), contents);
  assert.equal(options.length, downloads.length);
  contents.emit("destroyed");
  assert.equal(session.listenerCount("will-download"), 0);
});
