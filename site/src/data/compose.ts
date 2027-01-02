// Verbatim copy of the README Quick Start Compose block; compose.test.ts keeps them in sync.
export const composeYaml = `services:
  mydia:
    image: ghcr.io/getmydia/mydia:latest
    container_name: mydia
    environment:
      - PUID=1000
      - PGID=1000
      - TZ=America/New_York
      - URL_HOST=localhost
      - MOVIES_PATH=/media/library/movies
      - TV_PATH=/media/library/tv
      - MYDIA_TORRENT_DOWNLOAD_PATH=/media/downloads
    volumes:
      - ./config:/config
      - /path/to/media:/media
    ports:
      - 4000:4000
    restart: unless-stopped
`;
