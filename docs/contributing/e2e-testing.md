# Browser Testing

The web UI's browser tests use [Playwright](https://playwright.dev) and live in
`web/e2e/`. They start the real `mydia` binary on a temporary SQLite database.

```bash
./dev web-e2e                       # build the web UI and run everything
./dev web-e2e smoke.spec.ts --headed
```

The dev shell provides Chromium. The `setup` project creates the first admin,
`seed` loads `web/e2e/fixtures/library.sql`, and `app` runs the specs signed in
as that admin.

## What belongs in a browser test

Use a browser test for what only a real browser and server show together:
signing in, playback, live updates, layout. Test a component's behaviour with
Vitest and an API rule in the slice's Rust tests. Both are much faster.

## Never sleep

Playwright's assertions retry until they pass or time out. Assert on the thing
you are waiting for instead of waiting a fixed time.

```ts
await expect(page.getByText("Saved")).toBeVisible();
```

Test titles are snake_case and unique in their file, because the parity ledgers
refer to them by name.
