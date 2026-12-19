import type { InputHTMLAttributes, ReactNode, SelectHTMLAttributes } from "react";
import { HeroIcon } from "./heroIcons";

/** `CoreComponents.input/1` error line. */
export function FieldError({ children }: { children: ReactNode }) {
  return (
    <p className="mt-1.5 flex gap-2 items-center text-sm text-error">
      <HeroIcon name="exclamation-circle" className="size-5" />
      {children}
    </p>
  );
}

function Hint({ error, hint }: { error?: string | null; hint?: ReactNode }) {
  return (
    <>
      {hint && !error && <p className="mt-1.5 text-xs text-base-content/50">{hint}</p>}
      {error && <FieldError>{error}</FieldError>}
    </>
  );
}

const LABEL = "label mb-1 text-sm font-medium text-base-content/80 whitespace-normal";

/** `CoreComponents.input/1`, text-like types. */
export function TextField({
  label,
  hint,
  error,
  containerClass,
  className,
  ...rest
}: {
  label?: string;
  hint?: ReactNode;
  error?: string | null;
  containerClass?: string;
} & InputHTMLAttributes<HTMLInputElement>) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL}>{label}</span>}
        <input
          className={[
            className ??
              "w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100",
            error && "input-error",
          ]
            .filter(Boolean)
            .join(" ")}
          {...rest}
        />
      </label>
      <Hint error={error} hint={hint} />
    </div>
  );
}

/** `CoreComponents.input/1`, `type="select"`. */
export function SelectField({
  label,
  hint,
  error,
  containerClass,
  className,
  children,
  ...rest
}: {
  label?: string;
  hint?: ReactNode;
  error?: string | null;
  containerClass?: string;
} & SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL}>{label}</span>}
        <select
          className={[
            className ??
              "w-full select bg-base-200/50 transition-colors duration-150 focus:bg-base-100",
            error && "select-error",
          ]
            .filter(Boolean)
            .join(" ")}
          {...rest}
        >
          {children}
        </select>
      </label>
      <Hint error={error} hint={hint} />
    </div>
  );
}

/** `CoreComponents.input/1`, `type="checkbox"`. */
export function CheckboxField({
  label,
  containerClass,
  ...rest
}: { label: ReactNode; containerClass?: string } & Omit<
  InputHTMLAttributes<HTMLInputElement>,
  "type"
>) {
  return (
    <div className={containerClass}>
      <label>
        <span className="label">
          <input type="checkbox" className="checkbox checkbox-sm" {...rest} />
          {label}
        </span>
      </label>
    </div>
  );
}
