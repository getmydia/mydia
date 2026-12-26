export interface InstallPlatform {
  id: 'portainer' | 'truenas' | 'unraid' | 'synology';
  name: string;
  /** How Mydia is installed there, in one sentence. */
  route: string;
  guide: string;
}

const guide = (id: InstallPlatform['id']) => `https://docs.mydia.dev/latest/using/how-to/install-${id}/`;

/** Systems with a web page for running apps, each with its own install guide. */
export const installPlatforms: InstallPlatform[] = [
  {
    id: 'portainer',
    name: 'Portainer',
    route: 'Add Mydia as a stack: paste the Compose file into the web editor and deploy it.',
    guide: guide('portainer'),
  },
  {
    id: 'truenas',
    name: 'TrueNAS',
    route: 'Add Mydia as a custom app with Install via YAML, on two datasets of your pool.',
    guide: guide('truenas'),
  },
  {
    id: 'unraid',
    name: 'Unraid',
    route: 'Add Mydia as a container on the Docker tab, with one share for media and downloads.',
    guide: guide('unraid'),
  },
  {
    id: 'synology',
    name: 'Synology',
    route: 'Add Mydia as a project in Container Manager, on DSM 7.2 or later.',
    guide: guide('synology'),
  },
];

/**
 * Off while the published docs lack these guides: they appear under `latest`
 * with 1.0 (docs/contributing/releasing.md).
 */
export const SHOW_INSTALL_PICKER = false;
