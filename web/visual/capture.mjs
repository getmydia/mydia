import fs from "node:fs";
import path from "node:path";

export const VIEWPORTS = {
  desktop: { width: 1920, height: 1080 },
  phone: { width: 375, height: 812 },
};

export function resolvePath(template, ids) {
  return template.replace(/\{([A-Za-z_]+)\}/g, (_, key) => {
    const value = ids ? ids[key] : undefined;
    if (value === undefined || value === null) {
      throw new Error(`missing seed id "${key}" for path ${template}`);
    }
    return String(value);
  });
}

function locatorFor(page, spec) {
  if (typeof spec === "string") {
    return page.locator(spec);
  }
  if (!spec || typeof spec !== "object") {
    throw new Error(`bad locator ${JSON.stringify(spec)}`);
  }
  if (spec.role) {
    return page.getByRole(spec.role, { name: spec.name, exact: Boolean(spec.exact) });
  }
  if (spec.label) {
    return page.getByLabel(spec.label, { exact: Boolean(spec.exact) });
  }
  if (spec.text) {
    return page.getByText(spec.text, { exact: Boolean(spec.exact) });
  }
  if (spec.placeholder) {
    return page.getByPlaceholder(spec.placeholder, { exact: Boolean(spec.exact) });
  }
  if (spec.testId) {
    return page.getByTestId(spec.testId);
  }
  if (spec.css) {
    return page.locator(spec.css);
  }
  throw new Error(`unknown locator ${JSON.stringify(spec)}`);
}

export function maskSelectorsFor(screen, side) {
  const out = [];
  for (const mask of screen.masks || []) {
    if (!mask || typeof mask.reason !== "string" || mask.reason.trim() === "") {
      throw new Error(`screen "${screen.id}" has a mask without a reason`);
    }
    const selector =
      side === "elixir" ? mask.elixirSelector || mask.selector : mask.spaSelector || mask.selector;
    if (selector) {
      out.push(selector);
    }
  }
  return out;
}

export function attachRequestTracker(page) {
  let inFlight = 0;
  let idleSince = Date.now();
  const ignored = new WeakSet();

  const live = (request) => {
    const type = request.resourceType();
    return type === "eventsource" || type === "websocket";
  };

  page.on("request", (request) => {
    if (live(request)) {
      ignored.add(request);
      return;
    }
    inFlight += 1;
    idleSince = Date.now();
  });

  const done = (request) => {
    if (ignored.has(request)) {
      return;
    }
    inFlight = Math.max(0, inFlight - 1);
    if (inFlight === 0) {
      idleSince = Date.now();
    }
  };

  page.on("requestfinished", done);
  page.on("requestfailed", done);

  return {
    async quiet({ quietMs = 450, timeoutMs = 12000 } = {}) {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        if (inFlight === 0 && Date.now() - idleSince >= quietMs) {
          return;
        }
        await page.waitForTimeout(50);
      }
    },
  };
}

export async function fillAndSubmitLogin(page, baseUrl, credentials) {
  await page.goto(`${baseUrl}/auth/login`, { waitUntil: "domcontentloaded" });
  const username = page.locator("#user_username");
  await username.waitFor({ state: "visible", timeout: 15000 });
  await username.fill(credentials.username);
  await page.locator("#user_password").fill(credentials.password);
  await page.locator("#login-form button[type=submit]").click();
  await page.waitForURL((url) => url.pathname !== "/auth/login", { timeout: 25000 });
}

async function waitForImages(page) {
  const deadline = Date.now() + 6000;
  while (Date.now() < deadline) {
    const pending = await page
      .evaluate(() => {
        const h = window.innerHeight;
        const w = window.innerWidth;
        return Array.from(document.images).filter((img) => {
          const r = img.getBoundingClientRect();
          return (
            r.width > 0 &&
            r.height > 0 &&
            r.bottom > 0 &&
            r.right > 0 &&
            r.top < h &&
            r.left < w &&
            !img.complete
          );
        }).length;
      })
      .catch(() => 0);
    if (pending === 0) {
      return;
    }
    await page.waitForTimeout(150);
  }
}

async function scrollThrough(page) {
  await page
    .evaluate(async () => {
      const step = Math.max(200, Math.floor(window.innerHeight * 0.8));
      const height = Math.max(document.documentElement.scrollHeight, document.body.scrollHeight);
      for (let y = 0; y <= height; y += step) {
        window.scrollTo(0, y);
        await new Promise((resolve) => setTimeout(resolve, 45));
      }
      window.scrollTo(0, 0);
    })
    .catch(() => {});
}

export async function waitForReady(page, tracker) {
  await page.waitForLoadState("domcontentloaded").catch(() => {});
  await page
    .evaluate(async () => {
      if (document.fonts?.ready) {
        await document.fonts.ready;
      }
    })
    .catch(() => {});
  await tracker.quiet();
  await scrollThrough(page);
  await tracker.quiet();
  await waitForImages(page);
  await page
    .evaluate(() => {
      return new Promise((resolve) => {
        requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)));
      });
    })
    .catch(() => {});
  await tracker.quiet({ quietMs: 250, timeoutMs: 4000 });
}

async function applyMasks(page, selectors) {
  if (selectors.length === 0) {
    return [];
  }
  return page
    .evaluate((list) => {
      const counts = [];
      for (const selector of list) {
        const elements = Array.from(document.querySelectorAll(selector));
        for (const element of elements) {
          element.style.setProperty("visibility", "hidden", "important");
        }
        counts.push(elements.length);
      }
      return counts;
    }, selectors)
    .catch(() => selectors.map(() => 0));
}

export async function extractModel(page) {
  return page.evaluate(() => {
    const visible = (el) => {
      const style = getComputedStyle(el);
      if (
        style.display === "none" ||
        style.visibility === "hidden" ||
        Number(style.opacity) === 0
      ) {
        return false;
      }
      const rect = el.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    };
    const norm = (value) => (value || "").replace(/\s+/g, " ").trim();
    // biome-ignore lint/performance/useDomNodeTextContent: innerText is the rendered text (line breaks per block, hidden nodes skipped) that the model is split from; textContent would change the captured lines
    const raw = document.body.innerText || "";
    const lines = raw
      .split(/\n+/)
      .map((line) => norm(line))
      .filter(Boolean)
      .slice(0, 600);
    const text = lines.join("\n");

    const interactive =
      "a[href], button, input:not([type=hidden]), select, textarea, summary, [role=button], [role=link], [role=tab], [role=menuitem]";
    const controls = Array.from(document.querySelectorAll(interactive))
      .filter(visible)
      .map((el) => {
        const tag = el.tagName.toLowerCase();
        let role = el.getAttribute("role");
        if (!role) {
          if (tag === "a") {
            role = "link";
          } else if (tag === "button") {
            role = "button";
          } else if (tag === "select") {
            role = "combobox";
          } else if (tag === "input" || tag === "textarea") {
            role = "textbox";
          } else {
            role = "button";
          }
        }
        let name = el.getAttribute("aria-label") || el.getAttribute("title") || "";
        if (!name && tag === "input") {
          name = el.getAttribute("placeholder") || el.value || "";
        }
        if (!name && tag === "select") {
          name = (el.options[el.selectedIndex] && el.options[el.selectedIndex].text) || "";
        }
        if (!name) {
          // biome-ignore lint/performance/useDomNodeTextContent: the accessible name is the rendered text; textContent would add hidden and <script>/<style> text to the captured model
          name = el.innerText || el.getAttribute("placeholder") || "";
        }
        const href = tag === "a" ? el.getAttribute("href") : null;
        const out = { role, name: norm(name) };
        if (href) {
          out.href = href;
        }
        return out;
      })
      .slice(0, 400);

    const headings = Array.from(document.querySelectorAll("h1,h2,h3,h4,h5,h6"))
      .filter(visible)
      // biome-ignore lint/performance/useDomNodeTextContent: headings are captured as rendered (CSS-hidden parts skipped); textContent would change the model
      .map((el) => ({ level: el.tagName.toLowerCase(), text: norm(el.innerText) }))
      .slice(0, 120);

    const landmarkSelectors = ["aside", "header", "main", "footer", "nav", "[role=navigation]"];
    const landmarks = [];
    for (const selector of landmarkSelectors) {
      for (const el of Array.from(document.querySelectorAll(selector)).filter(visible)) {
        const rect = el.getBoundingClientRect();
        landmarks.push({
          tag: selector,
          x: Math.round(rect.x + window.scrollX),
          y: Math.round(rect.y + window.scrollY),
          width: Math.round(rect.width),
          height: Math.round(rect.height),
        });
      }
    }

    const root = document.documentElement;
    const rootAttrs = {};
    for (const attr of [
      "lang",
      "dir",
      "data-theme",
      "data-color-scheme",
      "data-theme-mode",
      "data-radius",
      "data-theme-source",
    ]) {
      if (root.hasAttribute(attr)) {
        rootAttrs[attr] = root.getAttribute(attr);
      }
    }

    return { title: document.title, rootAttrs, text, lines, controls, headings, landmarks };
  });
}

export async function createContextForSide(
  browser,
  { baseUrl, viewportName, colorScheme = "dark", storageState },
) {
  const viewport = VIEWPORTS[viewportName];
  if (!viewport) {
    throw new Error(`unknown viewport "${viewportName}"`);
  }

  const context = await browser.newContext({
    viewport,
    deviceScaleFactor: 1,
    colorScheme,
    locale: "en-US",
    timezoneId: "UTC",
    ...(storageState ? { storageState } : {}),
  });

  const baseOrigin = new URL(baseUrl).origin;
  await context.route("**/*", async (route) => {
    const request = route.request();
    const url = request.url();
    if (url.startsWith("data:") || url.startsWith("blob:")) {
      return route.continue();
    }
    let parsed;
    try {
      parsed = new URL(url);
    } catch {
      return route.abort();
    }
    if (parsed.origin === baseOrigin) {
      return route.continue();
    }
    if (parsed.hostname === "127.0.0.1" || parsed.hostname === "localhost") {
      return route.continue();
    }
    if (request.resourceType() === "image") {
      return route.fulfill({
        status: 200,
        contentType: "image/svg+xml",
        body: "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='60'><rect width='100%' height='100%' fill='#888'/></svg>",
      });
    }
    return route.abort();
  });

  return context;
}

async function runSteps(page, steps, baseUrl, resolvedPath) {
  for (const step of steps || []) {
    if (step.visitQuery !== undefined) {
      await page.goto(`${baseUrl}${resolvedPath}?${step.visitQuery}`, {
        waitUntil: "domcontentloaded",
        timeout: 30000,
      });
    } else if (step.click) {
      await locatorFor(page, step.click).first().click({ timeout: 12000 });
    } else if (step.wait) {
      await locatorFor(page, step.wait).first().waitFor({ state: "attached", timeout: 12000 });
    } else if (step.fill) {
      await locatorFor(page, step.fill.target).first().fill(step.fill.value, { timeout: 12000 });
    } else if (step.press) {
      await page.keyboard.press(step.press);
    } else if (step.waitMs) {
      await page.waitForTimeout(step.waitMs);
    } else {
      throw new Error(`unknown state step ${JSON.stringify(step)}`);
    }
  }
}

export async function captureScreen({
  browser,
  baseUrl,
  storageState,
  side,
  screen,
  state,
  viewportName,
  theme,
  resolvedPath,
  slug,
  outDir,
}) {
  const context = await createContextForSide(browser, {
    baseUrl,
    viewportName,
    colorScheme: theme.includes("light") ? "light" : "dark",
    storageState,
  });
  const page = await context.newPage();
  const tracker = attachRequestTracker(page);
  const result = { side, errors: [], screenshots: {}, model: null };

  try {
    await page.goto(`${baseUrl}${resolvedPath}${state.query ? `?${state.query}` : ""}`, {
      waitUntil: "domcontentloaded",
      timeout: 30000,
    });
    await runSteps(page, state.steps, baseUrl, resolvedPath);
    await waitForReady(page, tracker);
    const maskCounts = await applyMasks(page, maskSelectorsFor(screen, side));
    await tracker.quiet({ quietMs: 200, timeoutMs: 4000 });

    const dir = path.join(outDir, side);
    fs.mkdirSync(dir, { recursive: true });
    const viewportPng = path.join(dir, `${slug}-viewport.png`);
    const fullPng = path.join(dir, `${slug}-full.png`);
    await page.screenshot({
      path: viewportPng,
      fullPage: false,
      animations: "disabled",
      caret: "hide",
    });
    await page.screenshot({ path: fullPng, fullPage: true, animations: "disabled", caret: "hide" });
    const model = await extractModel(page);
    model.maskedElementCounts = maskCounts;
    result.screenshots = { viewport: viewportPng, full: fullPng };
    result.model = model;
  } catch (error) {
    result.errors.push(String(error?.message ? error.message : error));
    try {
      const dir = path.join(outDir, side);
      fs.mkdirSync(dir, { recursive: true });
      const failed = path.join(dir, `${slug}-failed.png`);
      await page.screenshot({ path: failed, animations: "disabled", caret: "hide" });
      result.screenshots.failed = failed;
    } catch {}
  } finally {
    await context.close().catch(() => {});
  }

  return result;
}
