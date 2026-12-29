import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, it } from 'vitest';
import { installPlatforms } from './platforms';

it('lists the platforms with an install guide, in order', () => {
  expect(installPlatforms.map((p) => p.id)).toEqual(['portainer', 'truenas', 'unraid', 'synology']);
});

it.each(installPlatforms)('links $name to a guide that exists', ({ id, guide }) => {
  expect(guide).toBe(`https://docs.mydia.dev/latest/using/how-to/install-${id}/`);
  const source = new URL(`../../../docs/using/how-to/install-${id}.md`, import.meta.url);
  expect(existsSync(fileURLToPath(source))).toBe(true);
});
