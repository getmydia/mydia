import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { meQuery, type User, useBootstrap } from "../../app/auth";
import { applyTheme } from "../../app/theme";
import { useT } from "../../i18n";
import { Segmented } from "../accounts/kit";
import { chosenTheme, ThemeGallery, themesOf } from "../accounts/ThemeGallery";
import { StepFrame, type StepProps } from "./StepFrame";

const MODES = ["system", "light", "dark"];

/** Theme: every choice shows on the whole page at once, and is saved only by Continue. */
export function LookStep({ nav, user }: StepProps) {
  const t = useT();
  const queryClient = useQueryClient();
  const custom = useBootstrap().data?.custom_themes ?? [];
  const lightThemes = themesOf("light", custom);
  const darkThemes = themesOf("dark", custom);
  const saved = user.preferences;
  const [picked, setPicked] = useState<Record<string, string>>({});
  const mode = picked.theme ?? MODES.find((m) => m === saved.theme) ?? "system";
  const choice = {
    theme: mode,
    light_theme: chosenTheme(picked.light_theme ?? saved.light_theme, lightThemes, "mydia-light"),
    dark_theme: chosenTheme(picked.dark_theme ?? saved.dark_theme, darkThemes, "mydia-dark"),
  };

  const pick = (key: keyof typeof choice, value: string) => {
    setPicked((p) => ({ ...p, [key]: value }));
    applyTheme({ ...saved, ...choice, [key]: value });
  };

  // However the step is left, the page goes back to what is saved by then.
  useEffect(
    () => () => {
      const current = queryClient.getQueryData<User | null>(meQuery.queryKey);
      if (current) {
        applyTheme(current.preferences);
      }
    },
    [queryClient],
  );

  return (
    <StepFrame
      nav={nav}
      title={t("Choose your look")}
      intro={t("Pick a theme and see it at once. You can change it later in your profile.")}
      onContinue={async () => {
        await nav.savePrefs(choice);
        return true;
      }}
    >
      <div>
        <Segmented
          id="welcome-theme"
          label={t("Theme")}
          value={mode}
          options={[
            { value: "system", label: t("Match my device"), icon: "computer-desktop" },
            { value: "light", label: t("Light"), icon: "sun" },
            { value: "dark", label: t("Dark"), icon: "moon" },
          ]}
          onChange={(v) => pick("theme", v)}
        />
        {mode !== "dark" && (
          <ThemeGallery
            id="welcome-light-themes"
            title={mode === "system" ? t("When your device is light") : t("Light theme")}
            slot="light"
            themes={lightThemes}
            selected={choice.light_theme}
            inUse={false}
            onPick={(id) => pick("light_theme", id)}
          />
        )}
        {mode !== "light" && (
          <ThemeGallery
            id="welcome-dark-themes"
            title={mode === "system" ? t("When your device is dark") : t("Dark theme")}
            slot="dark"
            themes={darkThemes}
            selected={choice.dark_theme}
            inUse={false}
            onPick={(id) => pick("dark_theme", id)}
          />
        )}
      </div>
    </StepFrame>
  );
}
