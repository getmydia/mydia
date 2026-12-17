export const screens = [
  {
    id: "plugins.admin",
    parityPage: "page:/admin/plugins",
    slice: "plugins",
    path: "/admin/plugins",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "plugins.integrations",
    parityPage: "page:/integrations",
    slice: "plugins",
    path: "/integrations",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "plugins.page",
    parityPage: "page:/plugins/:slug",
    slice: "plugins",
    path: "/plugins/fictional-demo",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
    exclude: {
      reason: "plugin guest frame requires an enabled wasm fixture; no shared fixture seeded yet",
    },
  },
  {
    id: "plugins.activity",
    parityPage: "page:/plugins/:slug/activity",
    slice: "plugins",
    path: "/plugins/fictional-demo/activity",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
    exclude: {
      reason: "plugin guest frame requires an enabled wasm fixture; no shared fixture seeded yet",
    },
  },
];
