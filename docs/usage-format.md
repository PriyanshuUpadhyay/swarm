# Usage and account format

`swarm usage --json` and `swarm usage --refresh --provider <claude|codex|agy> --json` print a usage
object. `swarm accounts --provider <p> --json` prints an account list. This file is the contract for
the two, and for the OpenUsage export of `swarm usage --format openusage`.

## Version

Each object has a `schema` key at the top: `swarm.usage.v1` for usage, `swarm.accounts.v1` for
accounts. A change in `v1` only adds fields or codes. A reader ignores a field or a code that it
does not know. A removed or renamed field, or a changed unit, needs `v2`.

## Usage object

`{"schema": "swarm.usage.v1", "meters": [meter, ...]}`. A meter is one usage window of one account.
Two accounts of one provider that sign in with the same email are one account, so only one of them
has meters: the account Orca uses next, then the one with a fresh reading, then one with any reading, then the one not named `system`,
then the first. The automatic account pick still reads every account.

The accounts are the ones Orca manages (`orca account list --json`, ADR 0190), plus the CLI's own
home as `system` while it is signed in. An Orca account's name comes from its email: lowercase, `@`
becomes `.`, and only `a-z`, `0-9`, `.`, `_` and `-` stay; a name that two accounts would share gets
`-` and the first characters of the Orca account id. AGY meters come from Orca's own AGY reads, one
account at a time.

Orca also reads Claude and Codex usage: the active account of each, and each idle Codex account
again when `orca account list` asks, at most once a minute. When Orca's reading of an account is
newer than swarm's, Orca calls it `ok`, and it has every window swarm's has, the account's meters
are Orca's (`source` `orca_rate_limits`). The active account takes Orca's top reading only when
Orca names it as the account read. A window that resets later than its own length after the
reading is refused, and swarm's reading stays. An account whose sign-in needs its owner (an
expired token, sign in again, no sign-in) keeps swarm's meters, so its `reason_code` stays. Orca
reads an idle Claude account only when it becomes active, so that one keeps swarm's reading.
Known limit: Orca's live reading of the active Claude account can carry its Fable week over from
an earlier fetch under a new `updatedAt`, so that window's `as_of_seconds` may be newer than the
number is.

| Field | Type | Meaning |
|---|---|---|
| `provider` | string | `claude`, `codex`, or `agy` |
| `account` | string or null | The account name. For AGY, the account name, `-`, and the quota group (`gemini` or `claude-gpt`), so each group is its own row. Null for a provider row with no account, such as an `agy` row when Orca did not answer |
| `email` | string or null | The sign-in email that Orca names for the account, to show in full. Null when Orca names none, such as a signed-out CLI home. Added in `v1`; an older swarm leaves it out |
| `label` | string | The name to show: the account name, the AGY quota group (`Gemini`, `Claude & GPT`), else the provider |
| `active` | boolean | Orca starts the provider's next agent on this account. When two accounts with one email fold into one, the active one is the row that stays. Added in `v1`; an older swarm leaves it out, which reads as false |
| `window` | string or null | The window id: `5h`, `7d`, `fb` (Fable week) for Claude; `primary` or `secondary`, with `<limit id>:` before it for a named Codex limit; bucket id (such as `gemini-5h`, `gemini-weekly`, `3p-5h`, `3p-weekly`) for AGY |
| `window_minutes` | integer or null | The window length in minutes |
| `used_pct` | integer or null | Percent used, 0 to 100. Null when there is no reading; never a zero in its place |
| `reset_time_seconds` | integer or null | When the window resets, in seconds since 1970 (UTC). Null when unknown or untouched (AGY epoch 0) |
| `state` | string | See the states below |
| `source` | string or null | Where the reading comes from: `claude_api`, `codex_app_server`, `orca_rate_limits` (read by Orca), or `agy_cli` (an older swarm) |
| `reason` | string or null | Text for a person. Do not parse it |
| `reason_code` | string or null | The machine code of `reason`. Set exactly when `reason` is set |
| `as_of_seconds` | integer or null | When the reading was taken, in seconds since 1970 (UTC) |
| `reset_credits` | object or null | Codex only: the usage limit resets that ChatGPT granted the account, the same on each of its window meters. Null for other providers, and for a Codex meter whose read failed or gave no count |
| `plan` | string or null | The plan in lowercase, the same on each of the account's window meters: Orca's (`planType`, such as `max_20x`, `pro` or `free`), else for Claude the one the sign-in names, such as `max`. Null when neither names one, and for AGY |

`reset_credits` is `{"available": <integer>, "expiry_time_seconds": [<integer or null>, ...] or null}`.
`available` is the count of resets the account can redeem in ChatGPT. `expiry_time_seconds` has one
entry per listed credit, in seconds since 1970 (UTC), soonest first; a null entry is a credit that
never expires, and it comes last. The list is null when Codex gave only the count, and it can be
shorter than `available`, because Codex may cap it. A read drops each credit that has expired since
the reading, and lowers `available` with it.

A meter `state` is one of five values:

| State | Meaning |
|---|---|
| `fresh` | A reading from the last 300 seconds (for AGY: Orca took it in the last 300 seconds) |
| `stale` | An older reading, or a reading that a failed refresh kept |
| `missing` | No reading yet, or the account is signed out |
| `failed` | Swarm could not read usage, and it has no reading to keep |
| `no_source` | Swarm has no usage source for this account or provider |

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
plain text. `no_source`, `read_failed` and `orca_rate_limit_error` have more than one text, and each text names the cause.
A meter read back from the cache file has the base text of its code, such as "Usage read failed".

| Code | Text | Meaning |
|---|---|---|
| `token_expired` | Token expired | The sign-in token expired. For Claude, a usage refresh tries to renew the token and reads usage again. If renewal fails, use Renew in the HUD. A chat also renews the token |
| `relogin_required` | Sign in again | The provider refused a token that has not expired |
| `no_credentials` | Account is signed out | The account has no sign-in |
| `refresh_failed` | Usage refresh failed; old reading | A refresh failed, and the meter keeps the old reading (`stale`) |
| `no_cached_usage` | No cached usage | No refresh has run yet; a refresh can fix it |
| `no_source` | No usage source | Swarm has no usage source, such as an API-key account |
| `read_failed` | Usage read failed | Swarm could not read usage and has no reading (`failed`) |
| `no_quota_windows` | No Codex quota windows | Codex answered with no quota window; a refresh does not fix it |
| `orca_rate_limit_error` | Orca could not read AGY usage | Orca's own AGY usage read failed; `reason` is Orca's error text |

`refresh_failed` keeps an old reading, so `used_pct` stays. `read_failed` has no reading, so
`used_pct` is null.

## OpenUsage export

`swarm usage --format openusage` does the same cached read as `swarm usage --json`, with no provider
call, and prints an `openusage.limits.v1` object: `schema`, `generatedAt`, `providers`, `errors`.

- The provider key is `<provider>` for the CLI's own login (`system`; `default` in an older swarm),
  else `<provider>@<account>`.
  OpenUsage reads the provider family as the text before the first `@`.
- `displayName` is the provider name, with the account name in parentheses when it is not the CLI's own login.
- `fetchedAt` is the newest `as_of_seconds` of the account, and `expiresAt` is 300 seconds later.
- `stale` is true when a meter of the account is `stale`. OpenUsage itself means "`expiresAt` has
  passed"; a `stale` meter in swarm is older than 300 seconds, so the two agree for a cached read.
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
| `provider` and `account` | provider key `<provider>` or `<provider>@<account>` |
| `window` | resource key (`session`, `weekly`, `fable`) |
| `used_pct` | `used`; also `remaining` = 100 - used, `utilization` = used / 100 |
| `reset_time_seconds` | `resetsAt` |
| `window_minutes` | `windowSeconds` (× 60) |
| `as_of_seconds` | `fetchedAt`; `expiresAt` = `fetchedAt` + 300 s |
| `state` `stale` | `stale` |
| `reason` of a `failed` meter | `errors[].message` |

## Left out

Both formats leave out tokens. The export also leaves out the plan, the home path, the email,
`env`, the state of each meter, and the reason codes.
