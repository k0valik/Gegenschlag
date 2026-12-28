# Detecting active players in a competitive CS2 game effectively

Status: research note, 2026-12-28.

Project decision (2026-12-28): Gegenschlag retains native Steam ID retrieval (`steamgc` + native
Steam worker for Coplay/GC roster) as the identity path. OCR/name-level matching is not used to
identify players; names cannot reliably join to SteamID64 for profile lookups. Coplay is useful for
recovering SteamIDs for all participants, including friends/teammates: GSI does not reliably expose
the complete local party, so known friend/party IDs must still be resolved explicitly to subtract
them from the candidate roster.

Scope: a normal player participating in Valve Competitive or Premier, trying to identify the
other nine accounts by SteamID64 during the match. Windows and Linux both matter for
Gegenschlag. This note distinguishes documented APIs, source-code observations, heuristics, and
methods that should be rejected for safety or policy reasons.

No live match validation was performed while preparing this note. Repository source and official
API documentation were inspected only.

## Executive conclusion

There is no documented, deterministic API found that gives an active Competitive/Premier player
all ten SteamIDs throughout the match.

The best private-app approach found is:

1. Use GSI for match context, local SteamID, and any player identities the client exposes.
2. Read Steam's Coplay / **View → Players** list. This list can include both teammates and
   opponents from the current match; it is not restricted to friends or teammates.
3. Select the group that belongs to the current match using GSI map-start time, timestamp
   proximity, group size, and known GSI teammates.
4. Supplement missing Steam friends separately, because Coplay appears to omit existing friends.
   Known friend SteamIDs can be excluded or supplied directly from demo data.
5. If GSI does not expose the full local team, use opt-in scoreboard OCR as supplemental evidence
   for team segmentation and in-game names.
6. Represent the roster as probabilistic and incremental, not instantly authoritative.
7. Reconcile after the match using Game Coordinator match data and/or the demo.

This can be effective, but it is a heuristic. It must not be described as guaranteed.

## Enemy team is the hard requirement

The product goal is not merely to list ten SteamIDs. It is to identify the five opposing players
whose profiles should be checked automatically. That adds a second problem: **team classification**.

Coplay has no team field. It only says “recently played with.” Therefore:

- Coplay can reconstruct candidate participants, but cannot distinguish teammates from enemies.
- GSI is authoritative for the local player and any teammates it exposes.
- Enemy IDs can be derived by subtracting confirmed local-team IDs from a complete, high-confidence
  match roster.
- If GSI exposes only the local player, the remaining Coplay IDs must be labeled `unknown`
  unless another source such as scoreboard OCR supplies team evidence.

The first live-data experiment must establish exactly which teammates Gegenschlag's GSI payload
exposes during Competitive and Premier. That single fact determines whether automatic enemy-team
classification is practical.

A full Steam stack makes Coplay harder because existing friends may be omitted, but those omitted
players are often teammates. Conversely, enemies can also be Steam friends and teammates can be
strangers, so neither assumption is safe enough to use as the primary classifier.

For an authoritative post-match roster, the most promising Gegenschlag-specific lead is the GC
match data already fetched by `src/lib/gcWorker.js`: current protobufs contain
`reservation.account_ids` inside match round statistics. That needs validation against real
responses, but it may provide the exact roster even when live detection was incomplete.

## What “effective” means here

A useful detector should maximize:

- completeness: all ten participants, including late joiners/reconnects where applicable;
- precision: no players from previous matches or unrelated recent games;
- latency: usable during warm-up, not only after the match;
- platform parity: Windows and Linux;
- stability: no game-process injection, memory reads, or hooks; any OCR must be isolated and
  explicitly enabled;
- explainability: the UI can say which players are confirmed, inferred, or missing.

These goals conflict. The most complete live source found is heuristic; the most authoritative
sources found are post-match.

## Method matrix

“Deterministic” below means the source contract identifies the current match roster. It does not
mean the network request can never fail.

| Method | Live roster | SteamID64 | Teams | Timing | Determinism | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| GSI `allplayers` | Sometimes | Yes, when populated | Yes | Live | Context-dependent | Observer/GOTV/replay may expose all; active Competitive usually does not |
| Steam Coplay / Players list | Usually most strangers | Yes | No | Live, fills over seconds | No | Best private-app live source; heuristic selection required |
| Direct Steam-client Coplay attach | Same as Coplay | Yes | No | Live | No | Windows and Linux implementations exist; undocumented interfaces |
| Steam friends-in-game supplement | Friends only | Yes | No | Live | Partial | Coplay appears to omit friends; map/group matching is ambiguous |
| Console `status` | Names/slots | Not in inspected CS2 output | No | On demand | Names only | Useful for friend-name resolution, not arbitrary SteamIDs |
| Steam friends-list UI/debug port | Friends only | Yes, via friend list | No | Live | Partial | Requires Steam debugging; local control port has security cost |
| Steam mini-profile rich presence | Friends only | Yes | No | Up to ~10 min stale | Weak | Fallback “maybe” only |
| GC `MatchListRequestLiveGameForUser` (`9154`) | Intended | Intended | Possibly | Live | Unconfirmed | Message exists; recent reports show no response |
| Third-party live overlay/service | Vendor-specific | Vendor-specific | Vendor-specific | Live | Not reproducible | Usually a proprietary or privileged integration |
| Manual scoreboard → Steam profile | One at a time | Yes | Yes | Live | Manual | Reliable fallback, not automatic |
| GC recent matches (`9141`) | Yes, after completion | Account IDs in reservation data | Indirect | Post-match | Promising | Gegenschlag already requests this data |
| Match share code / full game info (`9147`) | Yes | Account IDs | Yes | Post-match | Strong | Available through Watch → Your Matches |
| Downloaded demo | Yes | Yes | Yes | Post-match | Strong | Existing parser path; do not parse a demo while it is being written |
| A2S server query | Names only | No | No | Live | No | Not an account-identification source |
| OCR/screen scraping | Names/teams | No | Visually | Live | Supplemental | Opt-in; useful with Coplay, but OCR errors and name mismatches remain |
| Game memory/injection/hooks | Potentially | Potentially | Yes | Live | Unsafe | Rejected; VAC/anti-cheat risk |
| Packet capture/process network introspection | Potentially | Potentially | Yes | Live | Unsafe | Rejected; encryption and anti-cheat/policy risk |

## 1. Game State Integration (GSI)

### What it provides reliably

GSI is Valve's local push mechanism. A `gamestate_integration_*.cfg` file makes CS2 POST JSON to
a loopback HTTP endpoint.

For player detection it provides:

- `provider.steamid`: the local account;
- `map.name`, `map.mode`, `map.phase`: match context and lifecycle;
- `player`: the local player or currently spectated entity;
- `allplayers`: all identities the client is permitted to expose;
- team assignments and live state for exposed players.

Gegenschlag already models this correctly in `crates/engine/src/gsi/model/mod.rs`: `allplayers`
is populated only when the client is permitted to see those players, for example spectator,
replay, or GOTV. `crates/engine/src/gsi/cfg.rs` also treats `allplayers_*` as observer sections,
not normal live-player defaults.

### Limitation for an active Competitive player

Inspected overlay projects and community reports agree that a normal active Competitive/Premier
client generally does not expose the opposing team's SteamIDs through GSI. Depending on mode and
client state, it may expose only the local player or the local team.

The source comments in the inspected repositories are not completely consistent, so the correct
engineering rule is:

> Subscribe to `allplayers_*` if useful, log what actually arrives, and treat every returned
> SteamID as authoritative. Never assume the block is complete.

### Effectiveness

- Excellent match-lifecycle and local-identity source.
- Authoritative for every SteamID it does contain.
- Not a complete live roster source for an active Competitive player.
- Works on Windows and Linux.

## 2. Steam Coplay / Steam's Players list

This is the most useful live private-app source found.

Steam exposes:

- `GetCoplayFriendCount`
- `GetCoplayFriend`
- `GetFriendCoplayTime`
- `GetFriendCoplayGame`

The official [ISteamFriends documentation](https://partner.steamgames.com/doc/api/isteamfriends)
describes these as recently-played-with users, the game, and a Unix timestamp. It does **not**
promise a current-match roster, identical timestamps, completeness, or immediate updates.

The same data is visible manually in:

- Steam client: **View → Players**;
- `https://steamcommunity.com/my/friends/coplay/`.

**Coplay is not a teammates list.** In this context, “played with” means shared a game, match,
or server—not the same team. The inspected CS2Clean source records a real Competitive match
where all nine other players from both teams appeared in Coplay. That is the central reason
this approach can recover opponents without reading the game process.

It is still a recent-history list, not a guaranteed current-match roster.

### Observed CS2 behavior

Source comments in CS2Clean record real-match observations:

- all nine strangers had one shared Coplay timestamp;
- two newer entries were not in the match;
- another match produced eight players in the main group and one slightly apart;
- existing Steam friends were missing from the list.

These are observations, not Valve guarantees.

### Two ways to access it

#### Public Steamworks initialization

The inspected `cs2-stats-overlay-plus` loads `steam_api64.dll`, initializes Steam as AppID 730, and
calls the flat Steamworks functions.

Trade-offs:

- straightforward use of named exports;
- Windows-only in that implementation;
- holding an AppID 730 session can interfere with the running game or be terminated by Steam;
- should run in a disposable worker process.

#### Attach to the running Steam client

Poggicek's C++ project and CS2Clean instead load the Steam client's own library:

- Windows: `steamclient64.dll`;
- Linux: `steamclient.so`;

They use `CreateInterface`, `ConnectToGlobalUser`, and `GetISteamFriends`, then call Coplay
methods through the interface vtable.

Trade-offs:

- does not need to initialize a second AppID 730 SteamAPI session;
- CS2Clean implements both Windows and native Linux paths;
- interface versions and vtable slots are undocumented implementation details;
- a Steam update can break the adapter;
- isolate it in a worker and fail closed.

### Why “take the newest nine” is wrong

The newest Coplay entries can include players from other recent games. CS2Clean documents a real
match where the correct nine were **not** the newest entries.

A better selector:

1. Filter to CS2 (`appId == 730`) and remove the local SteamID.
2. Restrict to a window derived from GSI map start, with allowance for early reporting.
3. Sort by Coplay timestamp.
4. Group entries whose timestamps are close, rather than requiring exact equality.
5. Prefer the largest plausible group in the current match window.
6. Break ties toward the group nearer the current map start.
7. Fill small gaps using nearby entries, but retain lower confidence.
8. Never select a group that contradicts SteamIDs already observed authoritatively through GSI.

### Current match or previous match?

The API itself is a recent-history list and can return the previous match. The important empirical
question is whether CS2 adds the current match's roster at map load, and how atomically.

Inspected source says yes in observed matches: CS2Clean records CS2 reporting the current roster to
Steam when the match loads. It also records cases with extra newer non-match entries and partial
or split timestamps. Therefore the correct expectation is:

- the current roster often appears during warm-up;
- the previous roster may still be present alongside it;
- there is no documented atomic snapshot or match ID in Coplay;
- completeness and timing must be measured, not assumed.

A timing experiment should poll raw Coplay every 1-2 seconds from the GSI map transition through
warm-up and live, then compare each snapshot with the post-match GC/demo roster. Record when all
nine other IDs first appear, whether old IDs persist, and whether timestamps are shared or split.

### Effectiveness

- Usually identifies most or all strangers shortly after match load.
- Not deterministic.
- Can be stale, partial, delayed, or ambiguous.
- Does not provide reliable team assignments.
- Has concrete Windows and Linux source implementations, but Linux still needs local validation.

### Classifying the enemy team

Enemy detection is a derivation, not a Coplay feature:

```text
enemySteamIds = completeMatchRoster - confirmedLocalTeam
```

For this to be safe, all inputs must be high confidence:

1. `completeMatchRoster` contains exactly the current match's ten participants.
2. `confirmedLocalTeam` contains the local player plus the four teammates exposed by GSI.
3. No Coplay candidate contradicts a GSI-confirmed player.
4. The result contains exactly five enemies.

If GSI exposes all five local-team IDs and Coplay yields the complete match group, this is the same
mechanism used by the inspected stats overlay: the five roster members not observed on the local
team are treated as opponents.

If GSI exposes fewer than five local-team IDs, enemy classification remains incomplete. The UI may
still show profile data for candidate players, but it must not label them as enemies or compute an
“enemy trust factor” until team classification is sufficiently confident.

This is the key automation boundary: the manual scoreboard workflow can be approximated without
memory access, but only as a confidence-rated best effort.

## 3. Supplementing friends missing from Coplay

CS2Clean observed that Steam's Players/Coplay list omits existing friends. This matters especially
for full stacks, where a detector might report only four or five strangers.

### 3.1 Friends currently playing CS2

`GetFriendCount`, `GetFriendByIndex`, and `GetFriendGamePlayed` can identify friends currently in
CS2. That is not enough to prove they are in the same match.

Possible disambiguators:

- `steam_player_group` rich presence;
- current map rich presence;
- server IP/port when available;
- friends-list status text containing mode, map, and score.

Reliability is mixed. CS2Clean's design notes say server address, lobby ID, and some rich-presence
paths were empty in testing on both Windows and Linux. Its code retains party/map matching as a
supplement, but this must not be treated as authoritative.

### 3.2 Console `status`

With `-condebug`, CS2 writes console output to `game/csgo/console.log`. Running `status` prints the
connected player slots and names.

The inspected parser in CS2Clean expects rows like:

```text
id     time ping loss      state   rate name
0    42:54   13    0     active 786432 'Player01'
```

The inspected output contains **names, not SteamIDs**. Some third-party pages claim modern CS2
still prints SteamIDs on official servers, but that was not corroborated by the inspected source
or fixture. Do not depend on it.

Useful behavior:

- enumerate all active slots, including friends missing from Coplay;
- match a status name to exactly one known Steam friend;
- reject ambiguous names;
- consume names already matched to known players before matching strangers.

This is a friend-resolution aid, not a general SteamID roster API.

### 3.3 Steam friends-list UI/debug port

CS2Clean can read Steam's Friends List page when Steam runs with CEF debugging. The page shows
lines such as:

```text
Competitive - Office [ 5 : 0 ]
```

Matching a friend's line to the local player's line can identify friends in the same match.

Costs and risks:

- requires `-cef-enable-debugging` or the equivalent marker file;
- exposes a local port capable of controlling Steam;
- should be off by default and clearly warned about;
- still only finds friends, not strangers.

### 3.4 Steam mini-profile rich presence

A friend's public mini-profile may show their current mode/map/score. CS2Clean observed updates
only about every ten minutes, so this is explicitly a “maybe” fallback.

Use it only when:

- no stronger source is available;
- a roster slot is empty;
- the candidate set fits the number of empty slots;
- the UI marks the result as uncertain.

### 3.5 Scoreboard OCR as team and name evidence

If the product allows screen capture, the TAB scoreboard can supplement Coplay without reading the
game process. Its value is not SteamID extraction—the scoreboard does not contain SteamIDs—but:

- clean separation of local team and enemy team;
- the current in-game name for every occupied slot;
- a way to label Coplay candidates as teammate or enemy;
- a way to exclude known friends before roster selection.

For a known close roster, the workflow becomes:

1. Load the known SteamIDs for yourself and your friends from demo data.
2. Remove those IDs from Coplay candidates.
3. OCR the scoreboard into two ordered name lists: local team and enemy team.
4. Remove known friends' in-game names from the local-team list when possible.
5. Select the current-match Coplay group using map-start time and timestamp clustering.
6. Match each scoreboard name to a Coplay candidate's Steam persona name.
7. Use the scoreboard's team segment to label matched IDs as teammate or enemy.
8. Accept only one-to-one matches. Leave ambiguous or unmatched names unresolved.

The remaining local-team slot is the unknown teammate; the other five names are enemies. This can
be more reliable for team classification than GSI alone when GSI exposes only the local player.

Critical limitation: **the scoreboard shows the CS2 in-game name, while Coplay returns the Steam
persona name.** They are often similar but not guaranteed to match. OCR errors, truncated names,
Unicode, duplicate names, privacy settings, and name changes can all break the join. The system
must preserve `unknown` rather than assigning the wrong account.

OCR should be opt-in, run only on scoreboard capture, and retain the raw text plus confidence for
diagnostics. It is supplemental evidence, not an authoritative identity source.

## 4. Game Coordinator live-game request (`9154`)

Current CS2 protobufs define:

```proto
k_EMsgGCCStrike15_v2_MatchListRequestLiveGameForUser = 9154;

message CMsgGCCStrike15_v2_MatchListRequestLiveGameForUser {
    optional uint32 accountid = 1;
}
```

If supported, this is conceptually the right API: ask the GC for the user's current match.

However:

- a July 2026 public report shows the request being sent successfully but no `matchList` response;
- older reports also describe it stopping working;
- its presence in the protobuf does not prove the server still answers it;
- running a second GC session while CS2 is open may interfere with the game.

Recommendation: one isolated, explicitly authorized experiment. Do not make it the primary design
until a real response is captured and decoded.

## 5. Spectator, GOTV, replay, and observer clients

Gegenschlag's GSI model and observer sections are based on a real distinction: an observer/GOTV/
replay client can receive `allplayers` data that an active player does not.

This is useful for:

- broadcast tools;
- post-match review;
- analyst clients;
- demos and replays.

It does not solve the active-player requirement. In Competitive, a dead player can watch teammates,
not freely inspect the opposing team's identities.

## 6. Manual scoreboard and Steam profile lookup

The CS2 scoreboard can be used to open a player's Steam profile one at a time. This is a reliable
manual fallback and can also serve as ground truth when validating automatic detection.

It is not an automatic roster API:

- requires ten manual actions;
- may open the Steam overlay or a browser;
- does not provide a machine-readable current-match list;
- should remain a fallback, not the primary experience.

## 7. Post-match authoritative recovery

### 7.1 GC recent matches (`9141`)

Gegenschlag already sends `RecentUserGames` and decodes `MatchList` in:

- `src/lib/gcWorker.js`;
- `src/lib/matches.js`.

Current protobufs show this potential roster path:

```proto
message CMsgGCCStrike15_v2_MatchmakingServerRoundStats {
    optional CMsgGCCStrike15_v2_MatchmakingGC2ServerReserve reservation = 2;
    // map, round, scores, player stat arrays, ...
}

message CMsgGCCStrike15_v2_MatchmakingGC2ServerReserve {
    repeated uint32 account_ids = 1;
    optional uint64 match_id = 3;
    // ...
}
```

`parseMatch()` already retains the raw match bytes and decodes each round, but it does not yet
extract `reservation.account_ids`.

Recommended validation:

1. Capture one real `RecentUserGames` response.
2. For each round, inspect `roundstatsall[*].reservation.account_ids`.
3. Convert account IDs to SteamID64.
4. Compare against the in-game scoreboard and demo.
5. If stable, use it to reconcile or correct the live roster after the match.

This is the strongest Gegenschlag-specific lead for exact roster recovery.

### 7.2 Match share code and full game info (`9147`)

After the match, **Watch → Your Matches** provides a share code. It encodes match/outcome/token
values used by `MatchListRequestFullGameInfo` (`9147`).

This is suitable for:

- retrieving a completed match;
- downloading its demo;
- rebuilding the scoreboard;
- reconciling player identities.

It is not a live source: the share code normally becomes available after the match is recorded.

### 7.3 Demo parsing

A completed CS2 demo contains the roster and player identities. Gegenschlag already has demo
parsing infrastructure and can use it as authoritative post-match truth.

Rules:

- parse after `round.phase == "gameover"` or after the file is finalized;
- never continuously parse a demo while CS2 is still writing it;
- use the demo to correct names, teams, and missing SteamIDs;
- do not present post-match data as if it was available live.

## 8. Third-party stats services and live-match lookups

Leetify, CSStats, FACEIT, and Steam profile pages are good **after** a SteamID is known.

They do not solve the initial identity problem:

- no Leetify live “players in my current Valve match” endpoint was found;
- no official public CSStats API was found;
- FACEIT match details require a FACEIT match ID and are platform-specific;
- generic Steam Web API profile/friend endpoints do not expose an arbitrary user's current match
  roster;
- hosted live overlays generally rely on proprietary or privileged integrations not available
  to a private app.

Do not build a reverse lookup such as “map + current time → current players.” It is not a
supported data model and is likely to be wrong.

## 9. Methods found but rejected or low-value

### A2S server queries

`A2S_PLAYER` can return names, scores, and connection time. It does not provide SteamID64 and is
not a reliable account-identity source. Valve matchmaking servers may also restrict query data.

### Game memory, injection, hooks, or process tampering

These could reveal more internal state, but they conflict with the project's safety requirements
and create VAC/anti-cheat risk. They are excluded even if technically possible.

### Packet capture or game-process network introspection

Also excluded. It is invasive, may be encrypted, and is not necessary for the GSI/Coplay approach.

### Steam lobby APIs

The inspected overlay attempts to read lobby members through `FriendGameInfo_t` and Steam
matchmaking interfaces. Official Valve matchmaking does not reliably expose a normal Steam lobby
for this purpose. CS2Clean's testing also found lobby/server fields empty. Do not depend on it.

## Recommended Gegenschlag design

### Live phase

Build a roster ledger, not a single boolean “roster found.”

For each player retain:

```text
steamId64
displayName
teamRelation: self | teammate | opponent | unknown
sources: [gsi, coplay, friend_presence, status_name, manual]
firstSeenAt
lastSeenAt
confidence: confirmed | high | medium | low
evidence: timestamps, match window, group ID, conflicting IDs
```

Processing order:

1. **GSI facts:** insert the local player and every SteamID actually observed. Treat observed
   local-team players as confirmed teammates; never infer an enemy directly from Coplay.
2. **Match context:** record map start, mode, expected roster size, and current phase.
3. **Coplay candidates:** score timestamp groups against the current match window.
4. **Conflict check:** reject candidates that contradict confirmed GSI identities.
5. **Friend supplement:** add missing friends only with explicit evidence and lower confidence.
6. **Enemy derivation:** only when the match roster is complete and the local team is confirmed,
   derive enemies as `roster - localTeam`. Otherwise keep team relation `unknown`.
7. **Monotonic accumulation:** once a player is confidently identified in the current match, keep
   them for that match even if a later Coplay snapshot omits them.
8. **Uncertainty:** show “8/10 identified” rather than inventing two players.
9. **Late arrivals:** continue polling during warm-up and early live; back off once stable.

Suggested Coplay group score:

```text
group size near expected count
+ overlap with confirmed GSI teammates
+ proximity to GSI map-start time
+ tight timestamp clustering
+ matching rich-presence group/map when available
- overlap with the previous match's roster
- entries outside the current match window
- conflicts with confirmed players
```

Never finalize solely because a group has exactly nine entries.

### Post-match phase

1. Fetch recent GC matches.
2. Extract `reservation.account_ids` if present.
3. Fetch/download the demo when available.
4. Compare the authoritative roster against the live ledger.
5. Store:
   - live completeness;
   - false positives;
   - false negatives;
   - time to complete roster;
   - which source supplied each correction.

These measurements are necessary before claiming the detector is “effective.”

## Safety and implementation boundaries

Allowed:

- GSI over authenticated loopback HTTP;
- Steam Coplay through an isolated native worker;
- read-only console-log tailing;
- opt-in scoreboard OCR as supplemental team/name evidence, isolated from the game process;
- ordinary Steam/Leetify/FACEIT HTTPS APIs;
- manual profile lookup;
- post-match GC and demo parsing.

Not allowed for this feature:

- reading or writing CS2 memory;
- DLL injection or game-process hooks;
- packet capture;
- hidden credential collection;
- bypassing platform approval or anti-cheat controls.

Additional cautions:

- direct Steam-client vtable access is undocumented; isolate and version-detect it;
- do not copy AGPL CS2Clean code into a differently licensed project without reviewing the license;
- OCR reads displayed pixels but does not modify or attach to CS2. It is not known to be a VAC
  trigger by itself, but Valve and FACEIT policies are broader than memory tampering. FACEIT
  explicitly prohibits third-party assistance intended to provide an unfair advantage. Do not
  claim guaranteed anti-cheat compliance;
- no-memory architecture reduces risk but is not a universal guarantee of Valve/FACEIT approval;
- never log Steam auth tokens, GC credentials, or API keys.

## Validation plan

Before implementing the full UI, collect read-only diagnostics across real matches:

| Scenario | What to verify |
| --- | --- |
| Solo Competitive/Premier | Nine strangers found; no previous-match contamination |
| Three known friends | Known IDs are excluded; unknown teammate and five enemies resolve correctly |
| OCR name mismatch | CS2 nickname differs from Steam persona name; result remains unresolved |
| Enemy classification | Five GSI-confirmed teammates subtract cleanly from the ten-player roster |
| GSI exposes only self, no OCR | Team relation remains `unknown`; no false enemy labeling |
| Full five-stack | Coplay omissions are supplemented correctly |
| Mixed party | Party/map heuristics do not add outsiders |
| App started mid-match | Recent-window fallback finds the current roster |
| Same-map rematch | Old roster is cleared and not reused |
| Disconnect/reconnect | Missing player returns without duplicates |
| Steam Invisible | Detector reports the known limitation |
| Windows | `steamclient64.dll` attach and/or SteamAPI path |
| Linux native Steam | `steamclient.so` attach works on the target distro |
| Post-match GC | `reservation.account_ids` matches scoreboard/demo |

Record raw, redacted diagnostics: counts, timestamps, group membership, GSI-visible IDs, and final
scoreboard comparison. Do not include credentials.

## Open questions

1. Does `9154` return anything on current Valve Competitive/Premier matches?
2. Are `reservation.account_ids` populated consistently in `9141` responses?
3. How often is Coplay incomplete beyond the known friends omission?
4. Does Linux `steamclient.so` access remain stable across current Steam versions?
5. Can `steam_player_group` or server identity improve selection when Coplay is ambiguous?
6. How quickly does the complete group appear after map load?
7. What is the acceptable false-positive rate for automatic profile lookups?

## References inspected

### Implementations

- <https://github.com/Romboter/cs2-stats-overlay-plus> — inspected commit
  `50e6667d8746292172cd81a3ca320276923b663f`; GSI + exact-nine Coplay clustering.
  - [Coplay FFI implementation](https://github.com/Romboter/cs2-stats-overlay-plus/blob/50e6667d8746292172cd81a3ca320276923b663f/src/main/coplay.js)
  - [Exact-nine match detector](https://github.com/Romboter/cs2-stats-overlay-plus/blob/50e6667d8746292172cd81a3ca320276923b663f/src/main/match-detector.js)
  - [GSI roster pipeline](https://github.com/Romboter/cs2-stats-overlay-plus/blob/50e6667d8746292172cd81a3ca320276923b663f/src/main/gsi-server.js)
- <https://github.com/papelblume/cs2clean> — inspected commit
  `0977a34ca11f6cc14c8efb891b67f327bcbc07c5`; Windows/Linux Steam-client Coplay, better grouping,
  and friend supplements. This is the most useful implementation reference.
  - [Windows/Linux Coplay access](https://github.com/papelblume/cs2clean/blob/0977a34ca11f6cc14c8efb891b67f327bcbc07c5/src/main/steam/coplay.ts)
  - [Current-match Coplay group selection](https://github.com/papelblume/cs2clean/blob/0977a34ca11f6cc14c8efb891b67f327bcbc07c5/src/main/steam/pick.ts)
  - [Steam roster lifecycle and friend supplements](https://github.com/papelblume/cs2clean/blob/0977a34ca11f6cc14c8efb891b67f327bcbc07c5/src/main/game/steam.ts)
  - [Console `status` parser](https://github.com/papelblume/cs2clean/blob/0977a34ca11f6cc14c8efb891b67f327bcbc07c5/src/main/steam/console-log.ts)
  - [Friend-detection findings](https://github.com/papelblume/cs2clean/blob/0977a34ca11f6cc14c8efb891b67f327bcbc07c5/docs/FINDING-FRIENDS.md)
  - [Architecture and observed limitations](https://github.com/papelblume/cs2clean/blob/0977a34ca11f6cc14c8efb891b67f327bcbc07c5/docs/DESIGN.md)
- <https://github.com/Poggicek/CS2-Player-Fetcher> — minimal C++ Coplay implementation; explicitly
  documents missing-player behavior.
  - [Coplay retrieval and newest-nine selection](https://github.com/Poggicek/CS2-Player-Fetcher/blob/37c47662a07f23cf9b92a2b0a6b0aa020d0f9f32/src/main.cpp)
- <https://github.com/LooperSalty/cs2-tracker> — honest GSI limitation and `status` import fallback.
- <https://github.com/k6w/vantage> — post-match Steam/FACEIT/Leetify aggregation, not live detection.

### Protocol and API references

- <https://partner.steamgames.com/doc/api/isteamfriends>
- <https://github.com/SteamDatabase/GameTracking-CS2>
  - [CS2 GC protobuf definitions](https://github.com/SteamDatabase/GameTracking-CS2/blob/master/Protobufs/cstrike15_gcmessages.proto)
- <https://github.com/sak0a/node-cs2>
- <https://github.com/DoctorMcKay/node-globaloffensive>
- <https://help.steampowered.com/en/faqs/view/571A-97DA-70E9-FF74>
- <https://support.faceit.com/hc/en-us/articles/360015788779-What-is-deemed-to-be-a-cheat>

### Gegenschlag code

- `crates/engine/src/gsi/cfg.rs` — live versus observer GSI sections.
- `crates/engine/src/gsi/model/mod.rs` — `allplayers` visibility contract.
- `src/lib/gcWorker.js` — GC hello, recent-match request, response pump.
- `src/lib/matches.js` — match decoding and raw match preservation.
- `docs/plan/05-platform-parity.md` — current Windows/Linux capability matrix.
- `GGSC_TODO.md` — Linux GC feasibility work.
