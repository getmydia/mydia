import { useState } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "../accounts/kit";
import { available, resolveWidgets, type WidgetKey } from "../library/homeLayout";
import { widgetText } from "../library/widgetText";
import { COUNTRIES, countryFlag, validCountry } from "../metadata/countries";
import { guessCountry } from "./country";
import { StepFrame, type StepProps } from "./StepFrame";
import type { Prefs } from "./savePrefs";

/** Country and Home sections; guests also read how requests work. */
export function HomeStep({ nav, user }: StepProps) {
  const t = useT();
  const prefs = user.preferences;
  const storedCountry = validCountry(prefs.discover_home_country)
    ? prefs.discover_home_country
    : null;
  const stored = resolveWidgets(user.role, prefs.home_widgets);
  // Only a new account gets a guess: someone reopening the flow has a Home they
  // know, which pressing Continue must leave alone.
  const [guess] = useState(() =>
    prefs.onboarding === "pending" && !storedCountry ? guessCountry(navigator.languages) : null,
  );
  const [country, setCountry] = useState(storedCountry ?? guess ?? "");
  const [shown, setShown] = useState<ReadonlySet<WidgetKey>>(
    () => new Set<WidgetKey>(guess ? [...stored, "regional"] : stored),
  );
  const sections = available(user.role).map((w) => w.key);
  const text = widgetText(t);

  const show = (key: WidgetKey, on: boolean) =>
    setShown((s) => new Set(on ? [...s, key] : [...s].filter((k) => k !== key)));

  async function save(): Promise<boolean> {
    // The order chosen in Home's own editor stays; what is new goes to the end.
    const widgets = [
      ...stored.filter((k) => shown.has(k)),
      ...sections.filter((k) => shown.has(k) && !stored.includes(k)),
    ];
    const delta: Prefs = {};
    if (country && country !== storedCountry) {
      delta.discover_home_country = country;
    }
    if (widgets.join() !== stored.join()) {
      delta.home_widgets = widgets;
    }
    if (Object.keys(delta).length > 0) {
      await nav.savePrefs(delta);
    }
    return true;
  }

  return (
    <StepFrame
      nav={nav}
      title={t("Make it yours")}
      intro={t("Choose what you see when you open Mydia.")}
      onContinue={save}
    >
      {user.role === "guest" && (
        <div className="flex items-start gap-3 rounded-box bg-base-200 p-4 text-sm">
          <HeroIcon name="inbox-stack" className="size-5 shrink-0 text-primary" />
          <span>
            {t(
              "Find something in Discover and request it. An admin approves it, and it appears in your library when it is ready.",
            )}
          </span>
        </div>
      )}

      <div>
        <label htmlFor="welcome-country" className="mb-1 block text-sm font-medium">
          {t("Country")}
        </label>
        <select
          id="welcome-country"
          className="select w-full sm:max-w-sm"
          value={country}
          aria-describedby="welcome-country-hint"
          onChange={(e) => {
            setCountry(e.target.value);
            if (e.target.value) {
              show("regional", true);
            }
          }}
        >
          {/* A saved country cannot be cleared here, only changed. */}
          {!storedCountry && <option value="">{t("Not set")}</option>}
          {COUNTRIES.map(([code, name]) => (
            <option key={code} value={code}>
              {countryFlag(code)} {name}
            </option>
          ))}
        </select>
        <p id="welcome-country-hint" className="mt-1 text-sm text-base-content/70">
          {t("Used to show what is new in cinemas and to watch where you live.")}
        </p>
      </div>

      <fieldset>
        <legend className="mb-2 text-sm font-medium">{t("Sections on Home")}</legend>
        <div className="grid gap-2 sm:grid-cols-2">
          {sections.map((key) => (
            <label
              key={key}
              className="flex cursor-pointer items-start gap-3 rounded-box border border-base-300 p-3 has-checked:border-primary/50 has-checked:bg-primary/5"
            >
              <input
                type="checkbox"
                className="checkbox checkbox-primary checkbox-sm mt-0.5"
                checked={shown.has(key)}
                onChange={(e) => show(key, e.target.checked)}
              />
              <span className="min-w-0">
                <span className="block text-sm font-medium">{text[key][0]}</span>
                <span className="block text-xs text-base-content/60">{text[key][1]}</span>
              </span>
            </label>
          ))}
        </div>
      </fieldset>
    </StepFrame>
  );
}
