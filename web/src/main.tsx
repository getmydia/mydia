import { QueryClient } from "@tanstack/react-query";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { applyTheme } from "./app/theme";
import { App } from "./main-app";
import { createAppRouter } from "./router";
import "./styles/app.css";

const queryClient = new QueryClient();
const router = createAppRouter(queryClient);

const rootElement = document.getElementById("root");
if (!rootElement) {
  throw new Error("mydia: index.html has no #root element to mount the app into");
}

// The browser's last-known theme, before the first render and the first request.
applyTheme({}, "default");

createRoot(rootElement).render(
  <StrictMode>
    <App router={router} queryClient={queryClient} />
  </StrictMode>,
);
