import fs from "node:fs";
import path from "node:path";
import pixelmatch from "pixelmatch";
import { PNG } from "pngjs";

const TILE = 32;

function padPng(img, width, height) {
  if (img.width === width && img.height === height) {
    return img;
  }
  const out = new PNG({ width, height });
  for (let y = 0; y < img.height; y += 1) {
    for (let x = 0; x < img.width; x += 1) {
      const from = (y * img.width + x) * 4;
      const to = (y * width + x) * 4;
      out.data[to] = img.data[from];
      out.data[to + 1] = img.data[from + 1];
      out.data[to + 2] = img.data[from + 2];
      out.data[to + 3] = img.data[from + 3];
    }
  }
  return out;
}

function clustersFromMask(mask, width, height) {
  const cols = Math.ceil(width / TILE);
  const rows = Math.ceil(height / TILE);
  const counts = new Uint32Array(cols * rows);
  let total = 0;

  for (let y = 0; y < height; y += 1) {
    const rowBase = y * width * 4;
    const tileRow = Math.floor(y / TILE) * cols;
    for (let x = 0; x < width; x += 1) {
      if (mask[rowBase + x * 4 + 3] !== 0) {
        counts[tileRow + Math.floor(x / TILE)] += 1;
        total += 1;
      }
    }
  }

  const visited = new Uint8Array(cols * rows);
  const clusters = [];
  const queue = [];

  for (let index = 0; index < counts.length; index += 1) {
    if (counts[index] === 0 || visited[index]) {
      continue;
    }
    queue.length = 0;
    queue.push(index);
    visited[index] = 1;
    let pixels = 0;
    let minCol = cols;
    let maxCol = 0;
    let minRow = rows;
    let maxRow = 0;

    while (queue.length > 0) {
      const current = queue.pop();
      pixels += counts[current];
      const col = current % cols;
      const row = Math.floor(current / cols);
      if (col < minCol) {
        minCol = col;
      }
      if (col > maxCol) {
        maxCol = col;
      }
      if (row < minRow) {
        minRow = row;
      }
      if (row > maxRow) {
        maxRow = row;
      }

      for (let dy = -1; dy <= 1; dy += 1) {
        for (let dx = -1; dx <= 1; dx += 1) {
          const nc = col + dx;
          const nr = row + dy;
          if (nc < 0 || nr < 0 || nc >= cols || nr >= rows) {
            continue;
          }
          const next = nr * cols + nc;
          if (visited[next] || counts[next] === 0) {
            continue;
          }
          visited[next] = 1;
          queue.push(next);
        }
      }
    }

    clusters.push({
      x: Math.max(0, minCol * TILE - 8),
      y: Math.max(0, minRow * TILE - 8),
      width: Math.min(width, (maxCol + 1) * TILE + 8) - Math.max(0, minCol * TILE - 8),
      height: Math.min(height, (maxRow + 1) * TILE + 8) - Math.max(0, minRow * TILE - 8),
      pixels,
    });
  }

  clusters.sort((a, b) => b.pixels - a.pixels);
  return { total, clusters: clusters.slice(0, 40) };
}

export function diffImages(elixirPath, spaPath, diffPath) {
  const elixirPng = PNG.sync.read(fs.readFileSync(elixirPath));
  const spaPng = PNG.sync.read(fs.readFileSync(spaPath));
  const width = Math.max(elixirPng.width, spaPng.width);
  const height = Math.max(elixirPng.height, spaPng.height);
  const dimensions = {
    match: elixirPng.width === spaPng.width && elixirPng.height === spaPng.height,
    elixir: { width: elixirPng.width, height: elixirPng.height },
    spa: { width: spaPng.width, height: spaPng.height },
    compared: { width, height },
  };

  const a = padPng(elixirPng, width, height);
  const b = padPng(spaPng, width, height);
  const mask = new Uint8Array(width * height * 4);

  const diffPixels = pixelmatch(a.data, b.data, mask, width, height, {
    threshold: 0.1,
    includeAA: false,
    diffMask: true,
    alpha: 0.1,
  });

  const { clusters } = clustersFromMask(mask, width, height);

  const visual = new PNG({ width, height });
  for (let index = 0; index < width * height; index += 1) {
    const i = index * 4;
    if (mask[i + 3] !== 0) {
      visual.data[i] = 255;
      visual.data[i + 1] = 0;
      visual.data[i + 2] = 0;
      visual.data[i + 3] = 255;
    } else {
      const alpha = a.data[i + 3];
      const base = alpha === 0 ? 32 : Math.round((a.data[i] + a.data[i + 1] + a.data[i + 2]) / 3);
      const shade = Math.round(base * 0.35 + 24);
      visual.data[i] = shade;
      visual.data[i + 1] = shade;
      visual.data[i + 2] = shade;
      visual.data[i + 3] = 255;
    }
  }

  if (diffPath) {
    fs.writeFileSync(diffPath, PNG.sync.write(visual));
  }

  return {
    diffPixels,
    diffPercent: width * height > 0 ? (diffPixels / (width * height)) * 100 : 0,
    dimensions,
    clusters,
    diffPath: diffPath || null,
  };
}

function multisetDiff(elixirValues, spaValues, keyFn) {
  const remaining = new Map();
  for (const value of elixirValues) {
    const key = keyFn(value);
    remaining.set(key, (remaining.get(key) || 0) + 1);
  }
  const extra = [];
  for (const value of spaValues) {
    const key = keyFn(value);
    const count = remaining.get(key) || 0;
    if (count > 0) {
      remaining.set(key, count - 1);
    } else {
      extra.push(key);
    }
  }
  const missing = [];
  for (const [key, count] of remaining) {
    for (let i = 0; i < count; i += 1) {
      missing.push(key);
    }
  }
  return { missing, extra };
}

function controlKey(control) {
  return `${control.role} | ${control.name} | ${control.href || ""}`;
}

function landmarkKey(landmark) {
  return `${landmark.tag} | ${landmark.x},${landmark.y} | ${landmark.width}x${landmark.height}`;
}

export function diffModels(elixirModel, spaModel) {
  const lines = multisetDiff(elixirModel.lines || [], spaModel.lines || [], (line) => line);
  const controls = multisetDiff(elixirModel.controls || [], spaModel.controls || [], controlKey);
  const headings = multisetDiff(
    elixirModel.headings || [],
    spaModel.headings || [],
    (heading) => `${heading.level} | ${heading.text}`,
  );
  const landmarks = multisetDiff(
    elixirModel.landmarks || [],
    spaModel.landmarks || [],
    landmarkKey,
  );

  const title =
    elixirModel.title === spaModel.title
      ? null
      : { elixir: elixirModel.title, spa: spaModel.title };

  const rootAttrs = {};
  const attrKeys = new Set([
    ...Object.keys(elixirModel.rootAttrs || {}),
    ...Object.keys(spaModel.rootAttrs || {}),
  ]);
  for (const key of attrKeys) {
    if (elixirModel.rootAttrs?.[key] !== spaModel.rootAttrs?.[key]) {
      rootAttrs[key] = {
        elixir: elixirModel.rootAttrs?.[key] ?? null,
        spa: spaModel.rootAttrs?.[key] ?? null,
      };
    }
  }

  return {
    lines,
    controls,
    headings,
    landmarks,
    title,
    rootAttrs,
    maskedElementCounts: {
      elixir: elixirModel.maskedElementCounts || [],
      spa: spaModel.maskedElementCounts || [],
    },
  };
}

export function failureSummary(name, imageDiff) {
  const failures = [];
  if (!imageDiff.dimensions.match) {
    failures.push(
      `${name}: dimensions differ (elixir ${imageDiff.dimensions.elixir.width}x${imageDiff.dimensions.elixir.height}, spa ${imageDiff.dimensions.spa.width}x${imageDiff.dimensions.spa.height})`,
    );
  }
  if (imageDiff.diffPixels > 0) {
    failures.push(
      `${name}: ${imageDiff.diffPixels} differing pixels (${imageDiff.diffPercent.toFixed(3)}%)`,
    );
  }
  return failures;
}

export function modelFailures(modelDiff) {
  const failures = [];
  for (const key of ["lines", "controls", "headings"]) {
    const diff = modelDiff[key];
    if (diff.missing.length > 0) {
      failures.push(
        `model: ${diff.missing.length} ${key} missing in SPA: ${diff.missing.slice(0, 3).join(" ; ").slice(0, 400)}`,
      );
    }
    if (diff.extra.length > 0) {
      failures.push(
        `model: ${diff.extra.length} extra ${key} in SPA: ${diff.extra.slice(0, 3).join(" ; ").slice(0, 400)}`,
      );
    }
  }
  if (modelDiff.title) {
    failures.push(
      `title differs: elixir "${modelDiff.title.elixir}" vs spa "${modelDiff.title.spa}"`,
    );
  }
  return failures;
}

export function writeReport({ outDir, results, meta }) {
  const passed = results.filter((result) => result.status === "identical").length;
  const failed = results.length - passed;
  const summary = {
    runId: meta.runId,
    generatedAt: new Date().toISOString(),
    seed: meta.seed,
    total: results.length,
    passed,
    failed,
    results,
  };

  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(`${outDir}/results.json`, JSON.stringify(summary, null, 2));

  const md = [
    `# UI parity report`,
    ``,
    `Run: \`${meta.runId}\`  Seed: \`${meta.seed}\`  Total: ${results.length}  Passed: ${passed}  Failed: ${failed}`,
    ``,
    `| Status | Screen | State | Viewport | Theme | Viewport diff | Full diff | Failures |`,
    `| --- | --- | --- | --- | --- | ---: | ---: | --- |`,
    ...results.map((result) => {
      const vp = result.imageDiffs?.viewport?.diffPixels ?? "n/a";
      const full = result.imageDiffs?.full?.diffPixels ?? "n/a";
      const failures = (result.failures || []).map((f) => f.replace(/\|/g, "\\|")).join("; ");
      return `| ${result.status} | \`${result.screenId}\` | ${result.state} | ${result.viewport} | ${result.theme} | ${vp} | ${full} | ${failures} |`;
    }),
    ``,
  ].join("\n");
  fs.writeFileSync(`${outDir}/report.md`, md);

  const rel = (file) => (file ? path.relative(outDir, file).split(path.sep).join("/") : null);
  const rows = results.map((result) => {
    const imgs = [];
    const elixirShot = result.screenshotPaths?.elixir?.viewport;
    const spaShot = result.screenshotPaths?.spa?.viewport;
    const diffShot = result.diffPaths?.viewport;
    if (elixirShot) {
      imgs.push(`<div><div>Elixir</div><img src="${rel(elixirShot)}" /></div>`);
    }
    if (spaShot) {
      imgs.push(`<div><div>SPA</div><img src="${rel(spaShot)}" /></div>`);
    }
    if (diffShot) {
      imgs.push(`<div><div>Diff</div><img src="${rel(diffShot)}" /></div>`);
    }
    return `<h2>${result.status}: ${result.screenId} / ${result.state} / ${result.viewport} / ${result.theme}</h2><pre>${(result.failures || []).join("\n")}</pre><div class="row">${imgs.join("")}</div>`;
  });
  const html = `<!doctype html><meta charset="utf-8"><title>UI parity ${meta.runId}</title><style>body{font-family:sans-serif;background:#111;color:#ddd;padding:16px}h2{font-size:16px}.row{display:flex;gap:16px;overflow:auto}img{max-width:600px;border:1px solid #444}</style><h1>UI parity ${meta.runId} (seed ${meta.seed})</h1>${rows.join("\n")}`;
  fs.writeFileSync(`${outDir}/report.html`, html);

  return summary;
}
