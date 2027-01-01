import type { ServerFile } from '../lib/release-assets';

const DOWNLOAD = 'https://mydia.dev/download';
// The guide reaches `latest` with 1.0 (docs/contributing/releasing.md).
export const STANDALONE_GUIDE = 'https://docs.mydia.dev/dev/using/how-to/install-binary/';

export const INSTALL_SCRIPT = '/install-server.sh';
export const scriptCommands = {
  readFirst: `curl -fsSLO https://mydia.dev${INSTALL_SCRIPT}
less install-server.sh
sh install-server.sh`,
  piped: `curl -fsSL https://mydia.dev${INSTALL_SCRIPT} | sh`,
};

interface Step {
  title: string;
  body: string;
  commands: string;
}

export interface StandaloneSystem {
  id: 'linux' | 'macos' | 'windows';
  name: string;
  files: { label: string; file: ServerFile }[];
  steps: Step[];
  /** Whether install-server.sh covers it. */
  script: boolean;
  /** Shown under the name where the system is chosen. */
  note: string;
  /** What is left to do, answered by the guide's section for this system. */
  next: string;
}

const check = 'The last command compares the file with the checksum published in the release.';

export const standaloneSystems: StandaloneSystem[] = [
  {
    id: 'linux',
    name: 'Linux',
    note: 'Servers and NAS',
    script: true,
    files: [
      { label: 'x86-64', file: 'mydia-server-linux-x64.tar.gz' },
      { label: 'arm64', file: 'mydia-server-linux-arm64.tar.gz' },
    ],
    steps: [
      {
        title: 'Download and check',
        body: `On an ARM machine, start with ARCH=arm64. ${check}`,
        commands: `ARCH=x64
curl -fLO "${DOWNLOAD}/mydia-server-linux-$ARCH.tar.gz"
curl -fLO ${DOWNLOAD}/SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS`,
      },
      {
        title: 'Install the service',
        body: 'This copies Mydia to /opt/mydia and starts it now and with the computer, as a user named mydia. Give that user access to your media folders.',
        commands: `tar -xzf "mydia-server-linux-$ARCH.tar.gz"
sudo "./mydia-server-linux-$ARCH/mydia" service install`,
      },
    ],
    next: 'The guide covers settings, updates, and installing without root.',
  },
  {
    id: 'macos',
    name: 'macOS',
    note: 'Apple Silicon',
    script: true,
    files: [{ label: 'Apple Silicon', file: 'mydia-server-macos-arm64.tar.gz' }],
    steps: [
      {
        title: 'Download and check',
        body: check,
        commands: `curl -fLO ${DOWNLOAD}/mydia-server-macos-arm64.tar.gz
curl -fLO ${DOWNLOAD}/SHA256SUMS
shasum -a 256 --check --ignore-missing SHA256SUMS`,
      },
      {
        title: 'Install the service',
        body: 'Mydia starts now and each time you log in. Keep the folder: the service runs from it.',
        commands: `mkdir -p ~/Applications
tar -xzf mydia-server-macos-arm64.tar.gz -C ~/Applications
cd ~/Applications/mydia-server-macos-arm64
./mydia service install`,
      },
    ],
    next: 'The guide lists where Mydia keeps its data, settings and logs.',
  },
  {
    id: 'windows',
    name: 'Windows',
    note: '64-bit',
    script: false,
    files: [{ label: 'x86-64', file: 'mydia-server-windows-x64.zip' }],
    steps: [
      {
        title: 'Download and check',
        body: 'Open PowerShell as an administrator. The last command prints True when the file matches the checksum published in the release.',
        commands: `$zip = "mydia-server-windows-x64.zip"
Invoke-WebRequest -UseBasicParsing ${DOWNLOAD}/$zip -OutFile $zip
Invoke-WebRequest -UseBasicParsing ${DOWNLOAD}/SHA256SUMS -OutFile SHA256SUMS
(Select-String $zip SHA256SUMS).Line.Split()[0] -eq (Get-FileHash $zip).Hash`,
      },
      {
        title: 'Install the service',
        body: 'Mydia starts now and with the computer. The icacls line keeps its data and secret keys from other users of the computer. The program is not signed yet, so Windows may warn you.',
        commands: `Expand-Archive $zip -DestinationPath $env:ProgramFiles
mkdir -Force "$env:ProgramData\\mydia"
icacls "$env:ProgramData\\mydia" /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F"
cd "$env:ProgramFiles\\mydia-server-windows-x64"
.\\mydia.exe service install`,
      },
    ],
    next: 'The guide lists where Mydia keeps its data, settings and logs.',
  },
];
