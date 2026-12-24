import { ipcRenderer } from "electron";

/** Saves the image under the last right-click with the filename the page gave it. */
export function installImageSave(): void {
  let image: HTMLImageElement | undefined;
  window.addEventListener("contextmenu", (event) => {
    // A thumbnail's button covers its image, so the event target is not enough.
    image = document.elementsFromPoint(event.clientX, event.clientY)
      .find((element): element is HTMLImageElement => element instanceof HTMLImageElement);
  }, true);
  ipcRenderer.on("page:save-image", () => {
    if (!image?.isConnected) return;
    const link = document.createElement("a");
    link.href = image.src;
    link.download = image.dataset.saveName ?? "image";
    link.click();
  });
}
