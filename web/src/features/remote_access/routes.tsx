import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requirePlayer } from "../../app/player";
import { AdminRemoteAccessPage } from "./AdminRemoteAccessPage";
import { DevicesPage } from "./DevicesPage";

/** `/devices` for any signed-in user, `/admin/remote-access` for admins. */
export const remoteAccessRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/devices",
    beforeLoad: requirePlayer(),
    component: DevicesPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/remote-access",
    beforeLoad: requirePlayer("admin"),
    component: AdminRemoteAccessPage,
  }),
];
