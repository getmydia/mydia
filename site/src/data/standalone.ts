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
  /** What is left to do, answered by the guide's section for this system. */
  next: string;
}

const check = 'The last command compares the file with the checksum published in the release.';

export const standaloneSystems: StandaloneSystem[] = [
  {
    id: 'linux',
    name: 'Linux',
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
        title: 'Unpack and start',
        body: 'Mydia keeps its database in the folder you start it from.',
        commands: `tar -xzf "mydia-server-linux-$ARCH.tar.gz"
cd "mydia-server-linux-$ARCH"
./mydia serve`,
      },
    ],
    next: 'To start Mydia with the computer, set up the systemd service from the guide.',
  },
  {
    id: 'macos',
    name: 'macOS',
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
        title: 'Unpack and install the service',
        body: 'Mydia starts now and each time you log in. Run ./mydia serve instead to only try it.',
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
    files: [{ label: 'x86-64', file: 'mydia-server-windows-x64.zip' }],
    steps: [
      {
        title: 'Download and check, in PowerShell',
        body: 'The last command prints True when the file matches the checksum published in the release.',
        commands: `$zip = "mydia-server-windows-x64.zip"
Invoke-WebRequest -UseBasicParsing ${DOWNLOAD}/$zip -OutFile $zip
Invoke-WebRequest -UseBasicParsing ${DOWNLOAD}/SHA256SUMS -OutFile SHA256SUMS
(Select-String $zip SHA256SUMS).Line.Split()[0] -eq (Get-FileHash $zip).Hash`,
      },
      {
        title: 'Unpack and start',
        body: 'Mydia keeps its database and secret keys in your own user folder. The program is not signed yet, so Windows may warn you the first time.',
        commands: `Expand-Archive $zip -DestinationPath .
cd mydia-server-windows-x64
.\\mydia.exe --data-dir "$env:LOCALAPPDATA\\mydia" serve`,
      },
    ],
    next: 'To run Mydia as a Windows service, follow the guide. The service keeps its own data, so set it up before you add your library.',
  },
];
