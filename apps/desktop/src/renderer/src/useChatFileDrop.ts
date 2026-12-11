import { useEffect, useRef, useState, type DragEvent } from "react";

/** Only OS file drags belong to the composer; thread moves and text keep their handlers. */
export function useChatFileDrop(enabled: boolean, scope: string, onFiles: (files: File[]) => void) {
  const depth = useRef(0);
  const [dragging, setDragging] = useState(false);
  const reset = () => { depth.current = 0; setDragging(false); };
  useEffect(() => {
    reset();
    window.addEventListener("dragend", reset);
    window.addEventListener("drop", reset);
    window.addEventListener("blur", reset);
    return () => {
      window.removeEventListener("dragend", reset);
      window.removeEventListener("drop", reset);
      window.removeEventListener("blur", reset);
    };
  }, [enabled, scope]);
  // Portalled dialogs bubble through React's chat tree but are outside the panel.
  const hasFiles = (event: DragEvent) => event.currentTarget.contains(event.target as Node)
    && Boolean(event.dataTransfer?.types.includes("Files"));
  return {
    dragging: enabled && dragging,
    handlers: {
      onDragEnterCapture: (event: DragEvent) => {
        if (!enabled || !hasFiles(event)) return;
        event.preventDefault();
        depth.current += 1;
        setDragging(true);
      },
      onDragLeaveCapture: (event: DragEvent) => {
        if (!enabled || !hasFiles(event)) return;
        depth.current = Math.max(0, depth.current - 1);
        if (!depth.current) setDragging(false);
      },
      onDragOverCapture: (event: DragEvent) => {
        if (!enabled || !hasFiles(event)) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
      },
      onDropCapture: (event: DragEvent) => {
        if (!enabled || !hasFiles(event)) return;
        event.preventDefault();
        event.stopPropagation();
        reset();
        if (event.dataTransfer.files.length) onFiles(Array.from(event.dataTransfer.files));
      },
      // When chat drop is disabled (e.g. Composer mode or modals), let child drop zones
      // handle the event first and only block unhandled OS drops from navigating the page.
      onDragOver: (event: DragEvent) => {
        if (enabled || event.defaultPrevented || !hasFiles(event)) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "none";
      },
      onDrop: (event: DragEvent) => {
        if (enabled || event.defaultPrevented || !hasFiles(event)) return;
        event.preventDefault();
      },
    },
  };
}
