# Indexers

Indexers provide search capabilities for finding media releases. Mydia supports Prowlarr, Jackett, Newznab, and built-in Cardigann indexers.

See [Indexers](../reference/indexers.md) for the full list of supported indexer types.

## Prowlarr (Recommended)

Prowlarr is an indexer manager that aggregates multiple indexers into a single API.

### Setup

1. Navigate to **Admin > Configuration > Indexers**
2. Click **Add Indexer**, then **Connect to Prowlarr/Jackett**
3. Set **Type** to **Prowlarr**
4. Enter connection details:
   - Base URL: `http://prowlarr:9696`
   - API Key: Your Prowlarr API key
5. Test connection
6. Save

### Environment Variables

Every indexer variable is listed in [Environment variables](../reference/environment-variables.md#indexers).

## Jackett

Jackett is an alternative indexer proxy.

### Setup

1. Navigate to **Admin > Configuration > Indexers**
2. Click **Add Indexer**, then **Connect to Prowlarr/Jackett**
3. Set **Type** to **Jackett**
4. Enter connection details:
   - Base URL: `http://jackett:9117`
   - API Key: Your Jackett API key
5. Test connection
6. Save

### Environment Variables

Every indexer variable is listed in [Environment variables](../reference/environment-variables.md#indexers).

## Newznab

Newznab is the API protocol Usenet indexers expose. Any Newznab-compatible
service works here, including meta search aggregators such as NZBHydra2.

### Setup

1. Navigate to **Admin > Configuration > Indexers**
2. Click **Add Indexer**, then **Connect to Prowlarr/Jackett**
3. Set **Type** to **Newznab**
4. Enter connection details:
   - Base URL: `https://indexer.example`, or the deployment prefix your provider
     publishes, such as `https://indexer.example/proxy`
   - API Path: `/api` by default. Change it only if your provider serves the
     Newznab endpoint at another path, such as `/newznab/api`.
   - API Key: Your provider's Newznab API key
5. Test connection
6. Save

The Base URL identifies the service, and the API Path identifies the Newznab
endpoint on it. Mydia joins the two, so a base URL of
`https://indexer.example/proxy` with the default API Path requests
`https://indexer.example/proxy/api`.

### Environment Variables

Every indexer variable is listed in [Environment variables](../reference/environment-variables.md#indexers).

Mydia also includes built-in [Cardigann](cardigann-indexers.md) indexer support for connecting to indexers directly, without Prowlarr or Jackett.

See [Indexers Reference](../reference/indexers.md#configuration-fields) for the full list of Admin UI configuration fields.

## Indexer Priority

Every enabled indexer is searched concurrently on every query, and the results are aggregated and deduplicated into one pool. The **Priority** field on an indexer orders the indexer list; it does not make an indexer's results rank higher or arrive sooner.

To stop an indexer influencing results, disable it. To change which release wins, adjust the [quality profile](quality-profiles.md). See [How a Title Becomes a File](../explanation/media-pipeline.md#indexer-priority-does-not-do-what-its-name-suggests) for the details.

## Categories

Give an indexer default categories with the **Categories** field in its form, or
with `INDEXER_<N>_CATEGORIES`. Both take comma-separated Torznab category IDs,
such as `2000,5000`. Names such as `movies` are ignored. The default applies to
searches that do not pick categories of their own.

- `2000` - Movies
- `3000` - Audio
- `5000` - TV
- `7000` - Books

`3000` and `7000` are still valid Torznab categories, so an indexer can be
restricted to them. Mydia no longer has a library to put those
results in, though: a result in an Audio, Books or XXX category does not
auto-assign a library and prompts you to pick one instead.

## Rate Limiting

Set **Rate limit** in the indexer's form, or `INDEXER_<N>_RATE_LIMIT`, to cap how
hard Mydia hits an indexer.

!!! warning "The limit is per minute"
    The number is **requests per minute**, counted in a sliding one-minute window.
    `INDEXER_1_RATE_LIMIT=30` allows thirty searches a minute. Once the window is
    full, Mydia refuses further searches against that indexer until it drains,
    rather than queueing them.

    Leave it unset and there is no limit at all. If your indexer publishes an API
    rate limit, set this below it. Getting the unit wrong by reading it as
    per-second is a good way to earn a ban.

## Next Steps

- [Quality Profiles](quality-profiles.md) - Configure download preferences
- [Environment Variables](../reference/environment-variables.md) - All configuration options
