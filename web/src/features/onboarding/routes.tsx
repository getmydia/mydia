import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { RouteLoadError } from "../../app/LoadError";
import { WelcomePage } from "./WelcomePage";

/** The onboarding flow: for a signed-in user, but outside the shell. */
export const onboardingRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/welcome",
    validateSearch: (s: Record<string, unknown>): { step?: string } =>
      typeof s.step === "string" ? { step: s.step } : {},
    beforeLoad: requireAuth(),
    component: WelcomePage,
    errorComponent: RouteLoadError,
  }),
];
