import { StrictMode, useMemo } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "katex/dist/katex.min.css";
import "./index.css";
import { ChatHostProvider, ChatLocaleProvider, type ChatHost } from "@axiom/chat-ui";
import { isMac, MAC_TRAFFIC_LIGHT_INSET_CLASS, useFullScreen } from "./lib/window-chrome";
import { createDesktopChatHost } from "./desktopHost";
import { useDesktopLocale } from "./lib/locale";

function DesktopHost() {
  const { locale, selectLocale } = useDesktopLocale();
  const fullScreen = useFullScreen();
  const host = useMemo<ChatHost>(() => createDesktopChatHost({
    isMac,
    fullScreen,
    trafficLightInsetClass: MAC_TRAFFIC_LIGHT_INSET_CLASS,
  }), [fullScreen]);
  return <ChatLocaleProvider locale={locale} onChange={selectLocale}>
    <ChatHostProvider host={host}><App /></ChatHostProvider>
  </ChatLocaleProvider>;
}

const root = document.getElementById("root");
if (!root) {
  throw new Error("Root element not found");
}

createRoot(root).render(
  <StrictMode>
    <DesktopHost />
  </StrictMode>,
);
