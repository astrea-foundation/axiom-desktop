import assert from "node:assert/strict";
import test from "node:test";
import { generatedMediaFilename, uploadedImageFilename } from "@axiom/chat-ui/mediaFilename";
import { generatedMediaId } from "@axiom/chat-ui/toolPresentation";
import type { ToolActivity } from "@axiom/chat-core/viewTypes";

const image = `img_${"0a".repeat(12)}1234abcd`, video = `vid_${"0b".repeat(12)}5678dcba`;
const tool = (...content: unknown[]) => ({ callId: "functions.generate:0", name: "generate", title: "generate", kind: "other", status: "completed",
  input: {}, locations: [], content } as unknown as ToolActivity);

test("uploads keep their name with the extension of the stored bytes", () => {
  for (const [name, mimeType, expected] of [
    ["holiday photo.jpg", "image/png", "holiday photo.png"],
    ["holiday photo.PNG", "image/png", "holiday photo.PNG"],
    ["scan.jpeg", "image/jpeg", "scan.jpeg"],
    ["写真.webp", "image/png", "写真.png"],
    ["v1.2 final", "image/png", "v1.2 final.png"],
    ["C:\\pictures\\cat.gif", "image/gif", "cat.gif"],
    ["../../cat.png", "image/png", "cat.png"],
    [".png", "image/png", "image.png"],
    ["", "image/png", "image.png"],
  ] as const) assert.equal(uploadedImageFilename(name, mimeType), expected);
});

test("generated media is named by its permanent ID in Desktop and web results", () => {
  const desktop = tool({ type: "image" }, { type: "content", content: { type: "text",
    text: `Created one 1024×1024 image. Image ID: ${image}. Use generate with this image_id in reference_image_ids for further changes.` } });
  const web = tool({ type: "image" }, { type: "text",
    text: JSON.stringify({ image_id: image, width: 1024, source_image_ids: [`img_${"ff".repeat(16)}`] }) });
  for (const result of [desktop, web]) {
    assert.equal(generatedMediaId(result), image);
    assert.equal(generatedMediaFilename("image", generatedMediaId(result), "image/png"), "astrea-image-1234abcd.png");
  }
  const clips = [tool({ type: "text", text: `Created one video. Video ID: ${video}. It is displayed.` }),
    tool({ type: "text", text: JSON.stringify({ video_id: video, source_image_ids: [image] }) })];
  for (const clip of clips) assert.equal(generatedMediaFilename("video", generatedMediaId(clip)), "astrea-video-5678dcba.mp4");
});

test("composer downloads keep their prompt and add the ID", () => {
  assert.equal(generatedMediaFilename("image", image, "image/jpeg", "a-blue-mug"), "a-blue-mug-1234abcd.jpg");
  assert.equal(generatedMediaFilename("video", video, undefined, undefined), "astrea-video-5678dcba.mp4");
});

test("results without an ID get a plain name", () => {
  assert.equal(generatedMediaFilename("image", generatedMediaId(tool({ type: "image" }))), "astrea-image.png");
});
