# Usage and account format

`swarm usage --json` and `swarm usage --refresh [--provider <claude|codex|agy>] --json` print a
usage object. `swarm accounts --provider <p> --json` prints an account list. This file is the contract for
the two, and for the OpenUsage export of `swarm usage --format openusage`.

## Version

Each object has a `schema` key at the top: `swarm.usage.v1` for usage, `swarm.accounts.v1` for
accounts. A change in `v1` only adds fields or codes. A reader ignores a field or a code that it
does not know. A removed or renamed field, or a changed unit, needs `v2`.

## Usage object

`{"schema": "swarm.usage.v1", "meters": [meter, ...]}`. A meter is one usage window of one account.
Every meter comes from Orca's own usage reads (`orca account list --json`, ADR 0191). Swarm calls
no provider for usage and keeps no usage numbers. After an automatic pick's refresh fails, it keeps
only the time, in `usage-refresh-failed-<provider>` in its folder.

The accounts are the ones Orca manages (ADR 0190). The CLI's own home (`system`) has no meters. An
Orca account's name comes from its email: lowercase, `@` becomes `.`, and only `a-z`, `0-9`, `.`,
`_` and `-` stay; a name that two accounts would share gets `-` and the first characters of the Orca
account id. Orca accounts of one provider with the same email and the same organization (for Codex,
ChatGPT workspace) are one login, so they show once here and in the account list: under the name of
the first one that Orca could read, with the newest good reading of them, and `active` when Orca
uses any of them, or the CLI's own home with that login, next. When Orca names no organization, each
account is its own login. AGY has a row per Orca AGY account and quota group.

A Claude or Codex account takes Orca's top reading when Orca names it as the account read, or its
reading in Orca's list of idle accounts, whichever is newer. An account Orca has not read yet has
one `missing` meter (`no_cached_usage`). When Orca could not read an account, `reason` is Orca's
error (`orca_rate_limit_error`): on each window Orca kept from an earlier read, which is then
`stale`, else on one `failed` meter. Orca keeps no window of a signed-out account. A window that
resets later than its own length after the reading is `failed`. Orca names a free Codex account's
30-day window `session` with a 300-minute length, so for a `free` plan that window has
`window_minutes` 43200.

`swarm usage --json` prints what Orca has. `--refresh` first asks Orca to read again, through Orca's
local socket, since its CLI has no refresh: with `--provider`, that provider, and its meters only;
without it, Claude, Codex and AGY at once. Orca then reads every Claude and Codex account it
manages and the active AGY account. It answers after about 10 seconds even when an idle Claude
account is not read yet, and does not wait for an idle AGY account. When Orca does not answer, both
commands fail and print no meters.

Known limit: Orca's live reading of the active Claude account can carry its Fable week over from
an earlier fetch under a new `updatedAt`, so that window's `as_of_seconds` may be newer than the
number is.

| Field | Type | Meaning |
|---|---|---|
| `provider` | string | `claude`, `codex`, or `agy` |
| `account` | string or null | The account name. For AGY, the account name, `-`, and the quota group (`gemini` or `claude-gpt`), so each group is its own row. An older swarm also wrote null, for a provider row with no account |
| `email` | string or null | The sign-in email that Orca names for the account, to show in full. Null when Orca names none, such as a signed-out CLI home. Added in `v1`; an older swarm leaves it out |
| `label` | string | The name to show: the account name, the AGY quota group (`Gemini`, `Claude & GPT`), else the provider |
| `active` | boolean | Orca starts the provider's next agent on this account. Added in `v1`; an older swarm leaves it out, which reads as false |
| `window` | string or null | The window id: `5h`, `7d`, `fb` (Fable week) for Claude; `codex:primary` then `codex:secondary` for Codex, in Orca's order (an older swarm also wrote other limit ids before `:`); bucket id (such as `gemini-5h`, `gemini-weekly`, `3p-5h`, `3p-weekly`) for AGY |
| `window_minutes` | integer or null | The window length in minutes |
| `used_pct` | integer or null | Percent used, 0 to 100. Null when there is no reading; never a zero in its place |
| `reset_time_seconds` | integer or null | When the window resets, in seconds since 1970 (UTC). Null when unknown or untouched (AGY epoch 0) |
| `state` | string | See the states below |
| `source` | string or null | Where the reading comes from: `orca_rate_limits` (read by Orca). An older swarm also wrote `claude_api`, `codex_app_server` and `agy_cli` |
| `reason` | string or null | Text for a person. Do not parse it |
| `reason_code` | string or null | The machine code of `reason`. Set exactly when `reason` is set |
| `as_of_seconds` | integer or null | When the reading was taken, in seconds since 1970 (UTC) |
| `reset_credits` | object or null | Codex only: the usage limit resets that ChatGPT granted the account, the same on each of its window meters. Null for other providers, and for a Codex meter whose read failed or gave no count |
| `plan` | string or null | Orca's plan in lowercase (`planType`, such as `max_20x`, `pro` or `free`), the same on each of the account's window meters. Null when Orca names none, and for AGY |

`reset_credits` is `{"available": <integer>, "expiry_time_seconds": [<integer or null>, ...] or null}`.
`available` is the count of resets the account can redeem in ChatGPT. `expiry_time_seconds` has one
entry per listed credit, in seconds since 1970 (UTC), soonest first; a null entry is a credit that
never expires, and it comes last. The list is null when Codex gave only the count, and it can be
shorter than `available`, because Codex may cap it. A read drops each credit that has expired since
the reading, and lowers `available` with it.

A meter `state` is one of five values:

| State | Meaning |
|---|---|
| `fresh` | Orca took the reading in the last 300 seconds |
| `stale` | Orca took the reading earlier, or kept it after a failed read |
| `missing` | Orca has no reading of the account yet, or its reading has no window |
| `failed` | Orca could not read the account, or its reading of the window is invalid |
| `no_source` | An older swarm: no usage source for the account or provider |

## Account list

`{"schema": "swarm.accounts.v1", "provider", "source", "state", "revision", "modified", "auto",
"accounts": [account, ...]}`. `state` is `ready`, `unavailable`, or `no_source`. `auto` is the name
of the account that a launch with no `--account` takes, or null. `revision` is an opaque text for
the next change.

| Field | Type | Meaning |
|---|---|---|
| `name` | string | The account name |
| `email` | string or null | The sign-in email, when the CLI gives one |
| `home` | string | The account's folder |
| `env` | object of strings | The environment that a pane of this account gets |
| `auth_state` | string | `signed_in`, `signed_out`, or `unavailable` (swarm could not read the sign-in state) |
| `usage_state` | string | The worst meter `state` of the account |
| `usage_source` | string or null | As `source` of a meter |
| `remaining_pct` | integer or null | Percent left in the fullest window, 0 to 100, for `fresh` or `stale` |
| `summary` | string or null | Text for a person, such as `40% left` |
| `plan` | string, absent when unknown | Codex only: the ChatGPT plan of the login, such as `pro` or `free`. Swarm never picks or launches on a `free` account. The plan comes from the saved login token, so after an upgrade run `CODEX_HOME=HOME codex login` once, with the home that the refusal names, to refresh it |
| `active` | boolean | Orca starts the provider's next agent on this account |

## Reason codes

A reader matches `reason_code` and never the `reason` text, because the text can change (RFC 9457,
section 3.1.4). The list can grow. For a code that a reader does not know, it shows `reason` as
plain text. `read_failed` and `orca_rate_limit_error` have more than one text, and each text names the cause.
Swarm now writes only `no_cached_usage`, `no_quota_windows`, `read_failed` and
`orca_rate_limit_error`; the others come from an older swarm.

| Code | Text | Meaning |
|---|---|---|
| `token_expired` | Token expired | The sign-in token expired. A chat renews it |
| `relogin_required` | Sign in again | The provider refused a token that has not expired |
| `no_credentials` | Account is signed out | The account has no sign-in |
| `refresh_failed` | Usage refresh failed; old reading | A refresh failed, and the meter keeps the old reading (`stale`) |
| `no_cached_usage` | Not read yet | Orca has no reading of the account yet; a refresh can fix it |
| `no_source` | No usage source | Swarm has no usage source, such as an API-key account |
| `read_failed` | Usage read failed | Orca's reading of a window is invalid (`failed`) |
| `no_quota_windows` | No quota windows | Orca's reading has no usage window; a refresh does not fix it |
| `orca_rate_limit_error` | Orca could not read usage | Orca's own usage read failed; `reason` is Orca's error text, such as "Sign in again to use this account." |

`refresh_failed` keeps an old reading, so `used_pct` stays. `read_failed` has no reading, so
`used_pct` is null.

## OpenUsage export

`swarm usage --format openusage` does the same read of Orca as `swarm usage --json`, with no
refresh, and prints an `openusage.limits.v1` object: `schema`, `generatedAt`, `providers`, `errors`.

- The provider key is `<provider>@<account>`. The CLI's own login has no meters, so there is no bare
  `<provider>` key; an older swarm wrote one for it.
  OpenUsage reads the provider family as the text before the first `@`.
- `displayName` is the provider name, with the account name in parentheses.
- `fetchedAt` is the newest `as_of_seconds` of the account, and `expiresAt` is 300 seconds later.
- `stale` is true when a meter of the account is `stale`. OpenUsage itself means "`expiresAt` has
  passed". After a failed read swarm's `stale` can come sooner, since the numbers are from the read
  before.
- Claude `5h` is `session`, `7d` is `weekly`, `fb` is `fable`. The main Codex limit's 300-minute
  window is `session` and its 10080-minute window is `weekly`. AGY's 300-minute window is `session`
  and its 10080-minute window is `weekly`. Another window is left out.
- A meter with `used_pct` is a resource: `kind` `consumption`, `unit` `percent`, `used`, `limit`
  100, `remaining`, `utilization` (0 to 1), `resetsAt`, and `windowSeconds` when known.
- A `failed` meter adds `{"providerId", "message"}` to `errors`, once per account. A `missing` or
  `no_source` meter adds nothing. An account with no resource has no entry under `providers`.
- Times are ISO 8601 in UTC with milliseconds, such as `2026-07-13T01:39:30.000Z`.

| Swarm field | OpenUsage name |
|---|---|
| `provider` and `account` | provider key `<provider>@<account>` |
| `window` | resource key (`session`, `weekly`, `fable`) |
| `used_pct` | `used`; also `remaining` = 100 - used, `utilization` = used / 100 |
| `reset_time_seconds` | `resetsAt` |
| `window_minutes` | `windowSeconds` (× 60) |
| `as_of_seconds` | `fetchedAt`; `expiresAt` = `fetchedAt` + 300 s |
| `state` `stale` | `stale` |
| `reason` of a `failed` meter | `errors[].message` |

## Left out

Both formats leave out tokens. The export also leaves out the plan, the home path, the
email field (a provider key holds the account name, which comes from the email), `env`, the state of each meter, and the reason codes.
