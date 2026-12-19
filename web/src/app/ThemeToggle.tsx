import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api } from "../api/client";
import { flash } from "../components/Flash";
import { HeroIcon } from "../components/HeroIcon";
import { useT } from "../i18n";
import { meQuery, type User, useMe } from "./auth";

type Mode = "system" | "light" | "dark";
const MODES: readonly Mode[] = ["system", "light", "dark"];
const LEFT: Record<Mode, string> = { system: "0%", light: "33.333%", dark: "66.666%" };

function currentMode(user: User | null | undefined): Mode {
  const mode = user?.preferences.theme;
  return typeof mode === "string" && (MODES as readonly string[]).includes(mode)
    ? (mode as Mode)
    : "system";
}

/**
 * System, light or dark mode switch (Elixir `Layouts.theme_toggle/1`), saved
 * to the user's `theme` preference as the theme hook in
 * `MydiaWeb.Live.UserAuth` does. The change applies at once; a failed save
 * puts the old mode back and flashes the error.
 */
export function ThemeToggle({ id = "theme-toggle" }: { id?: string }) {
  const t = useT();
  const me = useMe();
  const queryClient = useQueryClient();
  const mode = currentMode(me.data);

  const setPrefs = (prefs: User["preferences"]) =>
    queryClient.setQueryData<User | null>(meQuery.queryKey, (u) =>
      u ? { ...u, preferences: prefs } : u,
    );

  const save = useMutation({
    mutationFn: async (next: Mode) => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", {
        body: { theme: next },
      });
      if (error || !data) {
        throw new Error("could not save the theme", { cause: error });
      }
      return data;
    },
    onMutate: (next) => {
      const before = me.data?.preferences;
      if (before) {
        setPrefs({ ...before, theme: next });
      }
      return before;
    },
    onSuccess: (prefs) => setPrefs(prefs as User["preferences"]),
    onError: (_err, _next, before) => {
      if (before) {
        setPrefs(before);
      }
      flash("error", t("Could not save your theme"));
    },
  });

  const button = (value: Mode, icon: string, title: string) => (
    <button
      className="relative flex p-2 cursor-pointer w-1/3 justify-center z-10"
      type="button"
      title={title}
      onClick={() => save.mutate(value)}
    >
      <HeroIcon name={icon} className="size-4 opacity-75 hover:opacity-100" />
    </button>
  );

  return (
    <div
      id={id}
      className="relative flex flex-row items-center border-2 border-base-300 bg-base-300 rounded-full"
    >
      <div
        className="theme-indicator absolute w-1/3 h-full rounded-full border-1 border-base-200 bg-base-100 brightness-200 transition-[left] duration-200"
        style={{ left: LEFT[mode] }}
      />
      {button("system", "hero-computer-desktop-micro", t("System theme"))}
      {button("light", "hero-sun-micro", t("Light theme"))}
      {button("dark", "hero-moon-micro", t("Dark theme"))}
    </div>
  );
}
