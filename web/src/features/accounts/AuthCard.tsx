import type { ReactNode } from "react";

/** The centred card the sign-in, second-factor and setup pages share. */
export function AuthCard({ wide = false, children }: { wide?: boolean; children: ReactNode }) {
  return (
    <div className="flex min-h-screen items-center justify-center bg-base-200 p-4 text-base-content">
      <div className={`card w-full bg-base-100 shadow-xl ${wide ? "max-w-2xl" : "max-w-md"}`}>
        <div className="card-body">{children}</div>
      </div>
    </div>
  );
}
