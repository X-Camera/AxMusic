import React from "react";
import ReactDOM from "react-dom/client";

import App from "./App";
import { bootstrapTheme } from "./lib/colorScheme";
import { installContextMenuGuard } from "./lib/contextMenu";
import "./styles/global.css";

installContextMenuGuard();
bootstrapTheme();

// 任务栏歌词窗口整窗透明，交给页面自绘（主窗不受影响）
if (new URLSearchParams(window.location.search).get("win") === "taskbar") {
  document.documentElement.dataset.win = "taskbar";
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
