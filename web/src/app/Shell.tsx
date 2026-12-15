import { Outlet } from "@tanstack/react-router";

export function Shell() {
  return (
    <div className="min-h-screen bg-base-200 text-base-content">
      <header className="navbar bg-base-100 shadow-sm">
        <span className="px-4 text-xl font-semibold">Mydia</span>
      </header>
      <main className="mx-auto max-w-5xl p-4">
        <Outlet />
      </main>
    </div>
  );
}
