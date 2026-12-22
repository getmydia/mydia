export const screens = [
  {
    id: "collections.list",
    parityPage: "page:/collections",
    slice: "collections-metadata",
    path: "/collections",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
    states: [
      {
        name: "preset-gallery",
        steps: [
          { click: { role: "button", name: "Browse presets" } },
          { wait: { css: "#preset-gallery-modal[open]" } },
        ],
      },
      {
        name: "new-modal",
        steps: [
          { click: { role: "button", name: "New Collection" } },
          { wait: { css: "#new-collection-modal[open]" } },
        ],
      },
    ],
  },
  {
    id: "collections.detail",
    parityPage: "page:/collections/:id",
    slice: "collections-metadata",
    path: "/collections/{section}",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
    states: [
      {
        name: "edit-modal",
        steps: [
          { click: { role: "button", name: "Edit Rules" } },
          { wait: { css: "#edit-collection-modal[open]" } },
        ],
      },
    ],
  },
  {
    id: "collections.detail_manual",
    parityPage: "page:/collections/:id",
    slice: "collections-metadata",
    path: "/collections/{collection}",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "collections.section_new",
    parityPage: "page:/sections/new",
    slice: "collections-metadata",
    path: "/sections/new",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "collections.section_detail",
    parityPage: "page:/sections/:id",
    slice: "collections-metadata",
    path: "/sections/{section}",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "collections.smart_space",
    parityPage: "page:/admin/smart-space",
    slice: "collections-metadata",
    path: "/admin/smart-space",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "metadata.discover",
    parityPage: "page:/discover",
    slice: "collections-metadata",
    path: "/discover",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
];
