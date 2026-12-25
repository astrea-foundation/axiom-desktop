/** Names offered when saving images and videos. Desktop and web share these,
 * and the same image always gets the same name, so saving it twice does not
 * leave copies that look unrelated. */
const EXTENSIONS: Record<string, readonly string[]> = {
  "image/png": ["png"], "image/jpeg": ["jpg", "jpeg"], "image/webp": ["webp"], "image/gif": ["gif"], "video/mp4": ["mp4"],
};
const IMAGE_EXTENSION = /\.(?:png|jpe?g|webp|gif)$/i;

/** `id` is the permanent `img_…`/`vid_…` ID, unique to each generation. */
export function generatedMediaFilename(kind: "image" | "video", id: string | null, mimeType?: string, label = `astrea-${kind}`): string {
  const extension = EXTENSIONS[mimeType ?? ""]?.[0] ?? (kind === "video" ? "mp4" : "png");
  return `${label}${id ? `-${id.slice(-8)}` : ""}.${extension}`;
}

/** The uploaded name, with the extension of the stored bytes: uploads are kept as PNG. */
export function uploadedImageFilename(name: string, mimeType: string): string {
  const extensions = EXTENSIONS[mimeType] ?? ["png"];
  const base = name.split(/[\\/]/).at(-1)!.trim();
  if (extensions.some(extension => base.toLowerCase().endsWith(`.${extension}`) && base.length > extension.length + 1)) return base;
  return `${base.replace(IMAGE_EXTENSION, "") || "image"}.${extensions[0]}`;
}
