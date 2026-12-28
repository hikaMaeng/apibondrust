# Model statistics

## Collection

The [dashboard host collector](../../../host/telemetry.py#L105) POSTs to the existing gateway admin route at `/admin/telemetry/drain` every 15 seconds. The host bridge accepts `--telemetry-interval` in seconds and `--telemetry-db` for the database path. The default database is `dashboard/work/telemetry.sqlite3`.

The [gateway buffer](../../../../crates/apibond-gateway/src/telemetry/mod.rs#L21) holds up to 4,096 finished requests per process. It overwrites the oldest record when full and skips an observation when the buffer is busy. The drain swaps buffers. JSON serialization runs on a blocking task after the swap. A failed transfer or gateway restart can lose the drained records. The [bridge read limit](../../../host/runtime.py#L132) of 10 MiB covers 4,096 records with two escaped, 512-byte model and backend identifiers plus scalar fields. The admin route requires loopback access and the existing bearer credential.

Only the dashboard host collects data. The browser reads `GET /api/native/telemetry` through the [dashboard server](../src/server/native/index.ts). This GET does not drain the gateway. SQLite holds one day of minute summaries and 30 UTC days of daily counts.

## Measurements

Requests enter the statistics once Apibond validates a configured model alias on a model POST. The elapsed time starts at gateway dispatch. The model label is the alias supplied by the client, including `auto`. Backend attribution comes from the proxied response. Internal hosted MCP rounds and batch submissions have no separate records.

- Success rate is successful responses divided by successful and failed responses. The denominator includes 429 and stream failures. Other 4xx responses and cancellations have their own counters.
- First response measures the first nonempty body frame. Completion measures the full request. Both percentiles are estimated from latency buckets.
- Output speed uses the sum of reported output tokens divided by the sum of durations for the same requests. Today's total and token coverage count observed usage. For a single Chat Completions choice, the reader uses the final `timings.predicted_n` if standard usage is absent. Hosted MCP responses have no token sample because the final round can omit earlier rounds.
- The [usage reader](../../../../crates/apibond-gateway/src/telemetry/usage.rs) reads up to 4 KiB of existing uncompressed Chat Completions, Responses, and Messages responses. It exports scalar usage only. Large terminal events, compressed bodies, and upstreams that omit usage can lower coverage. The gateway sends the original request and response frames as usual.

## Screen

The [Statistics view](../src/front/statistics/index.tsx#Statistics) uses the same [category tabs](../src/front/model-tabs/index.tsx#ModelTabs) as Overview. Open `#statistics` for LLM or `#statistics/embedding` for embeddings. Each tab lists every matching model with recorded traffic. The period buttons apply to the whole list. Models with no requests in that period retain their 30-day history.

[groupStatistics](../../../packages/dashboard_domain/src/front/model/categories/index.ts#groupStatistics) matches recorded aliases to the current routing snapshot. The LLM tab includes `auto`. Other holds historical aliases with no matching category. If the dashboard cannot read any route types, it shows all records together with a notice.
