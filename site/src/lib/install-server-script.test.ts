import { execFileSync, spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

/**
 * Runs the real install-server.sh as if on a Mac, where it needs no root and
 * writes only under HOME, against a fake release on disk.
 */
const script = fileURLToPath(new URL('../../public/install-server.sh', import.meta.url));
const ARCHIVE = 'mydia-server-macos-arm64.tar.gz';

describe.skipIf(process.platform === 'win32')('install-server.sh', () => {
  let dir: string;

  const executable = (path: string, body: string) => {
    writeFileSync(path, `#!/bin/sh\n${body}\n`);
    chmodSync(path, 0o755);
  };

  const run = (arch = 'arm64') => {
    executable(join(dir, 'bin/uname'), `[ "$1" = -m ] && echo ${arch} || echo Darwin`);
    return spawnSync('sh', [], {
      input: readFileSync(script),
      encoding: 'utf8',
      env: {
        PATH: `${join(dir, 'bin')}:${process.env.PATH}`,
        HOME: join(dir, 'home'),
        TMPDIR: join(dir, 'tmp'),
        MYDIA_DOWNLOAD_URL: pathToFileURL(join(dir, 'release')).href,
      },
    });
  };
  const installed = () => join(dir, 'home/Applications/mydia-server-macos-arm64');

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), 'install-server-'));
    for (const name of ['bin', 'home', 'tmp', 'release', 'build/mydia-server-macos-arm64']) {
      mkdirSync(join(dir, name), { recursive: true });
    }
    executable(join(dir, 'bin/id'), 'echo 501');
    executable(
      join(dir, 'build/mydia-server-macos-arm64/mydia'),
      'if [ "$1" = --version ]; then echo "mydia 1.2.3"; else echo "$PWD: $*" >>"$HOME/calls"; fi',
    );
    const archive = join(dir, 'release', ARCHIVE);
    execFileSync('tar', ['-czf', archive, '-C', join(dir, 'build'), 'mydia-server-macos-arm64']);
    const sum = execFileSync('sh', ['-c', 'sha256sum "$1" 2>/dev/null || shasum -a 256 "$1"', 'sh', archive], {
      encoding: 'utf8',
    }).split(' ')[0];
    writeFileSync(join(dir, 'release/SHA256SUMS'), `${sum}  ${ARCHIVE}\n`);
  });
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  it('installs the program and its service, and leaves no temporary files', () => {
    const result = run();
    expect(result.stderr).not.toContain('error:');
    expect(result.status).toBe(0);
    expect(result.stdout).toContain('mydia 1.2.3');
    expect(existsSync(join(installed(), 'mydia'))).toBe(true);
    expect(readFileSync(join(dir, 'home/calls'), 'utf8')).toMatch(/mydia-server-macos-arm64: service install\n$/);
    expect(execFileSync('ls', ['-A', join(dir, 'tmp')], { encoding: 'utf8' })).toBe('');
  });

  it('installs nothing when the checksum is wrong', () => {
    writeFileSync(join(dir, 'release/SHA256SUMS'), `${'0'.repeat(64)}  ${ARCHIVE}\n`);
    const result = run();
    expect(result.status).toBe(1);
    expect(result.stderr).toContain('does not match');
    expect(existsSync(installed())).toBe(false);
  });

  it('installs nothing when the release does not list the archive', () => {
    writeFileSync(join(dir, 'release/SHA256SUMS'), '<html></html>\n');
    expect(run().status).toBe(1);
    expect(existsSync(installed())).toBe(false);
  });

  it('refuses a system without a download', () => {
    const result = run('x86_64');
    expect(result.status).toBe(1);
    expect(result.stderr).toContain('no Mydia Server download for Darwin on x86_64');
  });

  it('does nothing when the download of the script stops halfway', () => {
    const text = readFileSync(script, 'utf8');
    expect(text.trimEnd().endsWith('\nmain "$@"')).toBe(true);
  });
});
