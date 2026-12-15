import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource-variable/sora";
import "@fontsource/instrument-serif";
import "@fontsource/instrument-serif/400-italic.css";
import "@fontsource-variable/inter";
import "@fontsource-variable/jetbrains-mono";
import "./styles/globals.css";
import { App } from "./App";
import { LiveAnnouncerProvider } from "./components/ui/SolarLiveRegion";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <LiveAnnouncerProvider>
      <App />
    </LiveAnnouncerProvider>
  </StrictMode>,
);
