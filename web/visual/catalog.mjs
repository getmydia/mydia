import { screens as accountsSettings } from "./screens/accounts_settings.mjs";
import { screens as collectionsMetadata } from "./screens/collections_metadata.mjs";
import { screens as downloads } from "./screens/downloads.mjs";
import { screens as indexersQuality } from "./screens/indexers_quality.mjs";
import { screens as library } from "./screens/library.mjs";
import { screens as plugins } from "./screens/plugins.mjs";
import { screens as smallAdmin } from "./screens/small_admin.mjs";
import { screens as streaming } from "./screens/streaming.mjs";
import { screens as system } from "./screens/system.mjs";

export const screens = [
  ...library,
  ...downloads,
  ...indexersQuality,
  ...collectionsMetadata,
  ...accountsSettings,
  ...system,
  ...streaming,
  ...smallAdmin,
  ...plugins,
];
