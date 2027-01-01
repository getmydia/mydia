import { expect, it } from 'vitest';
import { isServerFile, SERVER_FILES } from '../lib/release-assets';
import { standaloneSystems } from './standalone';

it('offers every server archive', () => {
  const offered = standaloneSystems.flatMap((s) => s.files.map((f) => f.file));
  expect([...offered, 'SHA256SUMS']).toEqual([...SERVER_FILES]);
});

it.each(standaloneSystems)('downloads files that exist on $name', ({ steps }) => {
  const commands = steps.map((s) => s.commands).join('\n').replaceAll('$ARCH', 'x64').replaceAll('/$zip', '/mydia-server-windows-x64.zip');
  const names = [...commands.matchAll(/mydia\.dev\/download\/([\w.-]+)/g)].map((m) => m[1]);
  expect(names).toHaveLength(2);
  expect(names.every(isServerFile)).toBe(true);
});
