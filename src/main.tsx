import React from "react";
import ReactDOM from "react-dom/client";

import App from "./App";
import { applyFonts } from "./fonts";
import { installOverflowTooltip } from "./overflowTooltip";
import { useStore } from "./store";
import "./styles.css";

// The default stacks are picked per platform in fonts.ts (VS Code's editor
// and UI defaults), and separate English/CJK families can be selected.
// Publish both stacks before the first render so CSS and xterm start in sync.
applyFonts(
  useStore.getState().bufferFontFamily,
  useStore.getState().panelFontFamily,
  [],
  "",
  useStore.getState().bufferCjkFontFamily,
);

// The WebView's native context menu exposes a Reload action. Reloading only
// resets the React page while the Rust session manager (and serial handles)
// keeps running, leaving invisible sessions behind. EdgeTerm provides its own
// context menus where needed, so suppress the native menu and its common
// keyboard shortcuts entirely.
document.addEventListener("contextmenu", (event) => event.preventDefault());
document.addEventListener(
  "keydown",
  (event) => {
    const reloadShortcut =
      event.key === "F5" ||
      ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "r");
    if (reloadShortcut) event.preventDefault();
  },
  { capture: true },
);

installOverflowTooltip();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
