import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles/fonts.css";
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
