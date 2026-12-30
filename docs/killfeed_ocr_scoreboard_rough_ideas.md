My original prompts / rough ideas, then claude and chatgpt suggestions / plus infos:


 okay, until then we will think about ADRs for scoreboard / killfeed capture.

 things I have had in mind, you can refine or iterate from them, this is just a rough idea:

 Killfeed: contains icons (weapon icons, wallbang, flashed, headshot, through smoke, "flying"), killer name, victim name, assister name.

 the most important is getting the killer and victims out of a kill.

 This is where the "ledger" idea earlier I had came in (maybe need to give better name because some ledger already exists).

 basically we could capture the information, that:

 We are CT side -> our teammate gets killed by 1 enemy. We would persist the information, that they killed with an AK (so we know at some point during the round they had an AK). We would record, that our friend got offed (so they cannot save weapon into the next round).

 of course this will need OCR detection (should be faster, assumably decoupled from the OCR recognition -> always crop to the top right corner, a kill in a killfeed stays "visible" for ~6 seconds, but they can stack if multiple kills arrive).
 so we don't need to poll every second, maybe every 3 seconds or something, run cheap fast detection, if killfeed detected -> run recognition model -> whatever got recorded, with confidence metrics etc save into our "ledger".

 need to handle deduplication if there are multiple "stacked" killfeeds are captured.

 also need to handle a "player map" that potentially could be "growing" as we get to know more players.

 we will only apply these to competitive matches. players are fixed by side, generally can be assumed 5-5 players.

 so when a killfeed arrives, we parsed it back, player names can be extracted (from the "colors" of the player names we can get info which team they are in) - so we could keep a persistent "who are the players in the game" player map as well.

 and then when new killfeed arrives (maybe same player killed another enemy / teammate), we would get to know a new name, and reinforce the same player name, maybe add another player "alias" under it if the recognition OCR model detected slightly different name (could have some kind of levenshtein or some
 approximation between names as well). this would be then a continuously building "player map", and during each round we could extend our ledger / reset player deaths etc by GSI, know which player saved potentially a weapon, which player could not save weapon because they died.


---



also, next thing is scoreboard detection. This is something I couldn't get right, but my logic is, that players intermittently (and some players never) actually press TAB that gives us a scoreboard. now scoreboard is important, as contains all the player names (can feed into our "player map"), and even more so it
 gives kill amounts / death amounts for each player (although it needs to be noted, that the player names can "move" around as they are sorted by whatever column the active player selects to sort by) so this would be quite hard to corroborate. and also there is a "second tab" on the scoreboard that adds infos like
 utility damage, flashes thrown etc - so we would need to detect the columns as well, so we don't conflate or input wrong info.

 also if the player presses the TAB and we capture it via OBS the "current dead" players during a round are shown dimmed (this woul dbe even harder to get).

 so most of this would just be a "reinforcement" that could tie into the whole "ledger" idea

---

# Claude on killfeed capture:

I'll check how CS2's economy and Game State Integration work right now, since the design hinges on both.

The change I'd make first is to **only estimate the enemy**. Your teammates' money and gear appear on the buy-time screens, and as far as I know GSI (the game's official data feed) switches to the teammate you're spectating once you die (test that). GSI won't give you everyone at once while you're playing, since the all-players data is for spectators and observers.

**The "ledger"**

I'd call it the **tally** and split it in two: an append-only list of observations (round, killer, victim, weapon, confidence), and per-player wallets recalculated from that list. When you later find that two names were one player, or a read was wrong, you fix the observation and recalculate.

**Enemy money**

Keep a range per player (say $2,100–3,400), not a single number. Income is mostly knowable:

- GSI includes each team's consecutive round losses, which drives the loss bonus. A win only drops it one step.
- The killfeed gives kill rewards by weapon, and every CT gets $50 for each T eliminated.
- Ts who plant and lose get $600, and Ts still alive when time expires get no loss bonus.

Spending is the uncertain part. A weapon in the killfeed shows they held it, not that they bought it: it could be a teammate's drop or looted from your side. Drops also move money between players, so estimate the **team total** first and split it second.

For saves, your logic works: anyone not seen dying keeps their gear, so the weapons you saw them use probably carry into the next round.

**Killfeed reading**

In competitive you die once per round, so `(round, victim)` handles almost all deduplication. I'd check for new rows every second rather than every three. It's cheap on a small crop, and it gives you several reads of each entry to vote on.

**Player map**

Seed it instead of growing it. One scoreboard capture gives all ten names, and if your Coplay-list work in Gegenschlag yields the enemies early enough, that does too. Each killfeed read then becomes "which of these five is it?", which is far easier than open-ended Levenshtein merging. Store sides as team A and B, because CT and T swap at halftime.

**Build this before any OCR**

Use demoparser2 on your demos to produce perfect killfeed and round events, feed those to the estimator, and compare with each player's real balance. That tells you how accurate this can get with flawless recognition. If you still delete demos after parsing, save per-round balances and equipment first.

On rules, I didn't find a Valve statement either way. Some FACEIT competition rules ban third-party software that gives an unfair advantage, and a live enemy-money readout could count, so check before using it in real matches. Post-match review is the safer use.

---

The biggest thing missing is a way to **know what you didn't see**. A missed killfeed entry doesn't look like an error. It looks like a player who survived and saved.

## Cross-checks

- Read a second source. The top HUD shows who's alive, and the scoreboard has running kill and death counts, which expose a miss even several rounds later.
- Give every player three states per round: died, survived and unknown. "Not seen dying" only becomes "survived" if the death count agrees.

## Capture and timing

- Put frames and GSI messages on one clock. Otherwise a kill near a round boundary lands in the wrong round.
- Gate capture on game state, so warmup, menus, alt-tab and demo playback never enter the data.
- Calibrate the crop for resolution, stretched aspect ratio, HUD scale and safe zone, and turn off any name-sanitizing setting.
- Keep the raw crops. You can rerun a better model on them, and they become labelled training data.
- You only need the answer by the next buy time. Capture during the round and run the heavier recognition at its end if it competes with the game.

## Kills that break simple rules

- Suicides, falls and bomb deaths count as deaths with no rewarded killer.
- Teamkills cost money.
- A dead player can still get a grenade or molotov kill.
- Kills after the round is decided still pay and still destroy equipment.
- Disconnects, bot takeovers and reconnects break the "ten fixed players" assumption. Check how each one moves money.

## Identity

- A name is evidence, not a key. Give each player an internal ID and attach name readings to it.
- Expect duplicate or copied names, clipped long names, emoji, non-Latin scripts and lookalikes such as `l`, `I` and `1`.
- Match all the names in a frame together, with each roster slot used once per role where that makes sense.
- Allow "unresolved". Forcing every read onto a player is the dangerous part of "coerced" truth, because one wrong merge corrupts two wallets.

## Structure

Keep four layers, each rebuildable from the one before:

1. Evidence is the crop and its timestamp.
2. A reading is what one model version saw, with its top few guesses and scores.
3. An event is several readings of the same killfeed row merged into one kill.
4. State is the alive status, inventory and money range derived from events.

Manual fixes go in as new records, never overwrites. Version the economy rules too, since Valve changes prices.

Two traps sit here. A model's "0.95" isn't necessarily right 95% of the time, so measure that on labelled crops. Repeated reads of one row also share the same mistakes, so three agreeing reads are weaker proof than they look.

Use game rules to flag impossible events, such as six deaths on one side. Don't let the money estimate rewrite what was observed: "he couldn't afford an AWP" may mean your estimate is wrong or a teammate dropped it.

## Testing

Record some of your own matches in OBS and download the demos of those same matches. You then have the true answer for every frame, and can score detection, name reading, identity matching and money separately. Also delete or corrupt a few events on purpose to see whether one miss fades after a round or poisons the whole half.

If I had to pick three to build from day one, they'd be kept evidence, the "unknown" state and the scoreboard cross-check. All three are painful to add later.

---

# Chatgpt on killfeed:

# Match event tracking and economy state reconstruction

Your proposed system is sound. I would keep the general idea, with one important architectural distinction:

**The killfeed is an observation source. Your ledger should be the record of facts inferred from observations. The current match state should be a separate projection calculated from those facts.**

That distinction matters because you will frequently learn something after the event happened, revise an earlier inference, or discover that an OCR observation was incorrect.

I'd call the append-only component a `Match Event Journal` or `Round Event Journal`. The word ledger is fine conceptually, but the journal terminology makes its role clearer.

There are also a few important mechanics to correct before designing it.

## 1. What a killfeed event actually tells you

Your interpretation of the weapon icon is correct, with one qualification.

Suppose the killfeed reports:

```text
Enemy A [AK-47] Friend B
```

You can establish:

- Enemy A killed Friend B.
- Enemy A used an AK-47 for the kill.
- Friend B is dead for the remainder of this competitive round.
- Enemy A possessed and used an AK-47 at the time of the kill.

You cannot establish:

- Enemy A still has that AK.
- Enemy A has no other primary weapon.
- Enemy A will retain the AK until round end.
- Friend B's weapon was an AK.
- Friend B's weapon was permanently lost to your team.

That last point is particularly important.

### Death does not necessarily mean weapon loss

When a player dies, their carried weapons are dropped. Another player can pick them up.

For example:

1. Your teammate has an AK.
2. An enemy kills them.
3. The AK is dropped.
4. Another teammate retrieves it.
5. That teammate survives the round.
6. Your team retains the AK into the next round.

Your original teammate cannot save the weapon personally, but the team can still save it.

I would therefore distinguish these facts:

| Fact | Certainty |
|---|---|
| Player died | Confirmed by killfeed |
| Player cannot personally save equipment | Confirmed |
| Weapon was dropped on death | Mechanically expected |
| Weapon was recovered by teammate | Unknown unless observed |
| Weapon was retained by team | Unknown unless subsequently established |

This suggests tracking weapons independently from their original owners.

A player's death should change their alive/dead state and create a possible dropped-weapon record. It should not automatically decrement the team's known weapon inventory.

The game event documentation also distinguishes player death, item pickup, item removal and item purchase events. These are separate events rather than one general inventory change. [cs2.poggu.me](https://cs2.poggu.me/dumped-data/game-events/?utm_source=chatgpt.com)

## 2. Important distinction: weapon use versus weapon ownership

I would create two separate concepts.

**Weapon observation:**

A player was observed using a specific weapon at a particular time.

**Weapon possession hypothesis:**

A player is believed to currently possess a specific weapon.

For example:

```text
12:34.120
Enemy A:
    observed_weapon = AK47
    evidence = killfeed
    confidence = 0.99
```

This creates a strong fact about weapon use.

It then creates a possession hypothesis:

```text
Enemy A:
    possible_inventory:
        AK47
        confidence = 0.95
        last_confirmed = 12:34.120
```

But the possession confidence must decay or be invalidated when new evidence arrives.

For example:

- Player dies: their possession ends.
- Player is observed using another weapon: their current active weapon changes, but the AK might still be carried.
- Player is observed acquiring another rifle: the previous rifle may have been dropped.
- Round ends and player survives: their last-known weapon may have been retained, but this is not guaranteed if they exchanged or dropped it.

This is a much more accurate representation than maintaining one mutable `primary_weapon` field.

For the economy planner, you ultimately care about the number of usable rifles on the team and who is likely to have them.

You don't necessarily need perfect ownership attribution for every weapon throughout the round.

---

## 3. What information is actually available?

There is an interesting distinction between GSI and the normal in-game UI.

CS2's GSI has the following relevant components:

| Component | Availability |
|---|---|
| `player_state` | Local player |
| `player_weapons` | Local player |
| `player_match_stats` | Local player |
| `allplayers_state` | Spectator/observer |
| `allplayers_weapons` | Spectator/observer |
| `allplayers_match_stats` | Spectator/observer |

The all-player components are explicitly marked as spectator-only in common GSI implementations. [GitHub](https://github.com/antonpup/CounterStrike2GSI/blob/master/CounterStrike2GSI/GameState.cs?utm_source=chatgpt.com)

GSI also does not provide a direct killfeed event stream. A recent implementation demonstrated reconstructing kills by comparing player kill/death counters between GSI updates, although that only works when the corresponding player statistics are available. [Hasan Alp Güngör](https://hasanalpgungor.com/en/blog/cs2-major-hud?utm_source=chatgpt.com)

For your use case, I would combine:

| Source | Primary responsibility |
|---|---|
| GSI | Match phase, current round, scores, local player state and inventory |
| Scoreboard OCR | Player names, cash, team membership and available statistics |
| Killfeed OCR | Killers, victims, weapons used and kill metadata |
| Local HUD | Additional observations of your own inventory |
| Offline demo parser | Ground truth for retrospective validation |

One useful discovery from the current CS2 game-event definitions is that `player_death` contains considerably more information than the killfeed needs to display:

- Killer
- Victim
- Assister
- Weapon
- Headshot
- Penetrated objects
- Through-smoke
- No-scope
- Attacker blind
- Attacker in air
- Damage and hitgroup

It even distinguishes weapon item identifiers and original-owner information. Obviously, OCR cannot recover all of those fields, but it gives you a good target schema for your normalized kill events. [cs2.poggu.me](https://cs2.poggu.me/dumped-data/game-events/?utm_source=chatgpt.com)

## 4. The player map: make identity independent of names and sides

I would make this a persistent, match-scoped registry.

One correction to your assumption: players are fixed to their teams, but their CT/T sides change at halftime. Your model should distinguish the two.

For example:

```text
Match Team A
    Player 1
    Player 2
    Player 3
    Player 4
    Player 5

Match Team B
    Player 6
    Player 7
    Player 8
    Player 9
    Player 10
```

During the first half:

```text
Team A = CT
Team B = T
```

After halftime:

```text
Team A = T
Team B = CT
```

This is important because you don't want to accidentally create new player identities when the sides change. Demo references also explicitly document player-team changes at halftime. ([Awpy reference](https://awpy.readthedocs.io/en/latest/reference.html))

### Suggested player representation

```text
MatchPlayer {
    player_id             // Internal, stable UUID
    team_id               // Stable match team
    current_side          // T / CT

    canonical_name
    aliases[]

    roster_confidence
    identity_confidence
}
```

The aliases could look like:

```text
Player 3

Canonical name:
    xX_Rush_Xx

Observed aliases:
    xX_Rush_Xx
    xX_Rush_xx
    xX_Rush_X

First observed:
    Round 1

Last observed:
    Round 18
```

The important thing is that aliases belong to an existing identity. They should not create new players automatically.

### Name matching

I would use a combination of:

1. Exact normalized name match.
2. Fuzzy string matching (Levenshtein or a similar distance).
3. Team/side compatibility.
4. Previously observed aliases.
5. Current scoreboard roster.
6. Visual position and player-row context.

Do not use Levenshtein alone.

Imagine you have two players:

```text
Player A: xX_S1mple_Xx
Player B: xX_S1mpl3_Xx
```

An OCR mistake can easily turn one into the other.

A particularly useful approach is to maintain an alias candidate rather than immediately merging identities.

For example:

```text
Observed:
    xX_S1mple_X

Candidates:
    Player A: 0.94
    Player B: 0.41

Resolution:
    Player A
```

If the two candidates are nearly equal, leave the observation unresolved until more information arrives.

### Team identification from colours

Your colour-based idea is useful.

I would extract the name's text colour as an additional classification feature.

However, I wouldn't make it the sole source of truth. HUD colour settings, player colour conventions and side changes can make the interpretation more complicated.

Use colour together with the roster and known side assignments.

Also maintain a distinction between:

- `team_id`: Which of the two match teams the player belongs to.
- `side`: Whether that team currently plays T or CT.

That distinction should exist throughout the application, not just in the player registry.

---

## 5. Killfeed detection and deduplication

Your proposed two-stage pipeline is exactly how I'd approach this.

I would make the detection stage extremely cheap and let recognition run only when there is new information.

### Stage A: Killfeed presence/change detector

Capture a fixed ROI from the top-right portion of the screen.

The typical death-notice display duration is six seconds (`hud_deathnotice_time` default), although this is configurable. [gamerconfig.eu](https://www.gamerconfig.eu/command/counter-strike/hud_deathnotice_time/?utm_source=chatgpt.com)

Your proposed three-second polling interval is a reasonable starting point.

I would nevertheless prefer something around 500–1,000 ms for the cheap detector.

Why?

Because you have a useful six-second observation window, but you don't know how quickly the feed will change during a multi-kill. Sampling more frequently gives you better temporal boundaries and more opportunities to capture partial or ambiguous events.

That doesn't mean running OCR every second.

My suggested flow:

```text
Screen capture
    |
    v
Crop killfeed ROI
    |
    v
Cheap presence / change detection
    |
    +-- No new information --> Discard
    |
    +-- New information
            |
            v
       Detect individual rows
            |
            v
       Compare against existing rows
            |
            +-- Existing event --> Update evidence
            |
            +-- New event --> OCR / recognition
                                  |
                                  v
                            Normalize fields
                                  |
                                  v
                            Deduplicate
                                  |
                                  v
                            Append event
```

You could even use simple image differencing before deploying a dedicated detector.

The killfeed has a reasonably structured layout. You don't necessarily need a general-purpose object detector to determine whether a new row has appeared.

### Stage B: Individual row recognition

I would recognize the individual elements separately.

| Element | Recognition method |
|---|---|
| Killer name | OCR |
| Victim name | OCR |
| Assister | OCR, where visible |
| Weapon | Icon classifier/template matching |
| Headshot | Icon classifier |
| Wallbang | Icon classifier |
| Through smoke | Icon classifier |
| No-scope | Icon classifier |
| Attacker in air | Icon classifier |
| Flash-related information | Icon classifier |

I would not ask one OCR model to interpret the entire killfeed line as a single string.

Weapons and metadata are visual symbols. Template matching or a small image classifier is a more appropriate solution.

It also lets you independently assign confidence to the weapon and name recognition.

For example:

```text
Kill observation:

killer:
    "Enemy123"
    confidence: 0.98

victim:
    "Friend456"
    confidence: 0.99

weapon:
    AK47
    confidence: 0.97

headshot:
    true
    confidence: 0.99

through_smoke:
    false
    confidence: 0.85
```

You don't need perfect recognition of every decorative icon to obtain the most important economic information.

### Stage C: Deduplication

This deserves more attention than it might initially seem.

The same killfeed event will appear in several consecutive screenshots.

Also, multiple events will shift the positions of existing rows.

I would avoid deduplicating exclusively using screen coordinates.

Instead, create a normalized signature:

```text
round_id
killer_id
victim_id
weapon
assister_id
special_flags
```

A particularly useful invariant exists in standard competitive:

**A player can only die once per round.**

Therefore, when you have confidently resolved the victim, you can use:

```text
UNIQUE(match_id, round_id, victim_id)
```

as a strong deduplication key.

That is considerably more reliable than comparing OCR text alone.

For incomplete observations:

```text
Observation 1:
    killer = Enemy A
    victim = Friend B
    weapon = unknown

Observation 2:
    killer = Enemy A
    victim = Friend B
    weapon = AK47
```

These should become two observations supporting one normalized kill event, rather than two kills.

I would retain both original observations and merge their extracted information into the same event.

If the victim itself cannot be identified, fall back to a combination of normalized text, icon fingerprint, image similarity and a short temporal window.

### Stage D: Handle unusual deaths

Do not assume every feed entry is a conventional enemy kill.

Your normalized event should support:

- Normal enemy kill.
- Teamkill.
- Suicide.
- Environmental death.
- Bomb-related death.
- Unknown attacker.

For example, falling off the map may kill a player without an identifiable enemy killer.

That still matters to your economy because the player cannot personally save equipment.

The killer and victim fields should therefore be nullable independently.

---

## 6. The actual Match Event Journal

This is where I'd separate raw evidence from normalized events.

I would use three layers.

**Layer 1: Raw observations**

Everything your detection systems observe.

Examples:

- OCR scoreboard snapshot.
- Killfeed screenshot.
- GSI update.
- Detected player name.
- Detected money value.
- Detected weapon icon.

These are immutable observations with timestamps and confidence.

**Layer 2: Normalized match events**

Observations translated into meaningful game events.

For example:

```text
RoundStarted
RoundFreezeEnded
PlayerDeath
WeaponUseObserved
PlayerNameObserved
PlayerCashObserved
PlayerInventoryObserved
PlayerSurvivedRound
RoundEnded
SideChanged
```

Some are direct observations, others are derived facts. Keep their origins distinguishable.

**Layer 3: State projections**

The current reconstructed match state.

For instance:

```text
CurrentMatchState
    Match
        Round
        Score
        TeamA
        TeamB

    Players[]
        PlayerIdentity
        AliveStatus
        Cash
        Inventory
        WeaponClaims[]

    Economy
        LossBonus
        TeamAvailableWeapons
        NextRoundReadiness
```

This is the state that your economy planner will consume.

The reason I prefer this over storing everything directly on a player object is that you can reconstruct the entire state from the event history.

Suppose OCR initially misreads:

```text
EnemyA -> EnemyB
```

You can correct the identity resolution and rebuild the projection without losing the underlying observation.

### Suggested normalized event structure

Something along these lines:

```text
MatchEvent {
    event_id

    match_id
    round_id

    event_type

    actor_id?
    target_id?

    payload

    observed_at
    estimated_event_time?

    confidence
    evidence_ids[]
}
```

For the killfeed:

```text
PlayerDeathEvent {
    killer_id?
    victim_id
    assister_id?

    weapon_used?

    headshot
    wallbang
    through_smoke
    noscope
    attacker_blind
    attacker_in_air
}
```

The actual timestamp of a kill is not necessarily the screenshot timestamp.

For example, if the detector last saw no killfeed event at 12:34:10 and first sees the new event at 12:34:11, you know the event appeared within that interval.

You can retain both:

```text
observed_at = 12:34:11

estimated_event_time:
    earliest = 12:34:10
    latest   = 12:34:11
```

This gives you a useful temporal model even when the OCR runs asynchronously.

---

## 7. Player lifecycle and round transitions

I would implement this as a state machine.

For every player, maintain a round-specific state:

```text
PlayerRoundState {
    alive_status:
        ALIVE
        DEAD
        UNKNOWN

    death_event_id?

    last_observed_weapon?

    inventory_claims[]

    cash_observations[]

    last_seen_at
}
```

### Round start

At the beginning of a new round:

- Reset all players to alive.
- Clear their previous-round death events from the current-round projection.
- Advance the round identifier.
- Carry forward equipment believed to have survived the previous round.
- Retain the match-level player registry and alias history.

Do not delete the previous round's events.

### Player death

When a killfeed event is accepted:

```text
PlayerDeath:
    victim = Player B
    killer = Player A
```

Update:

```text
Player B:
    alive_status = DEAD
    death_event_id = event_id
```

Also create a possible dropped-equipment observation if their previous inventory contained weapons.

The death itself is definitive. The weapon recovery is not.

### Round end

At round end, perform a reconciliation:

For each player:

| Previous state | Next-round interpretation |
|---|---|
| Alive, known AK | Likely retained AK |
| Alive, known AWP | Likely retained AWP |
| Alive, unknown inventory | Equipment unknown |
| Dead, weapon previously known | Weapon potentially recoverable by teammate |
| Dead, no known weapon | No primary weapon attributed |
| Dead, teammate observed recovering weapon | Weapon potentially retained by that teammate |

Then carry those claims forward into the next round.

This is where confidence matters.

For example:

```text
Player A:
    AK47
    status = SAVED_CANDIDATE
    confidence = 0.90
    evidence:
        weapon_observed_at_round_12
        player_survived_round_12
```

You should not necessarily call that `CONFIRMED_SAVED` unless you have an inventory observation at the round transition.

### Why use a weapon inventory independent of player identity?

Consider this:

```text
Round 5:

Player A has AK.
Player B has M4.
Player C has AWP.

Player A dies.
Player B dies.
Player C survives.

During the round:
    Player C picks up A's AK.

Round ends.
```

Your next-round state should ideally be:

```text
Player C:
    AWP
    AK
```

It should not be:

```text
Player C:
    AWP

Player A:
    dead, AK lost
```

The latter would underestimate your team's next-round equipment.

I'd eventually introduce a `WeaponAsset` abstraction:

```text
WeaponAsset {
    asset_id

    weapon_type

    original_owner_id?

    current_holder_id?

    status:
        CARRIED
        DROPPED
        PICKED_UP
        SAVED
        LOST
        UNKNOWN

    confidence

    evidence_ids[]
}
```

There is an important limitation: live killfeed OCR generally won't let you identify the exact physical weapon instance. Two players might have AKs, for example.

You can initially track weapon quantities and likely holders rather than pretending that you have unique asset identification.

---

## 8. Cash observations and the economy journal

Since you're already planning scoreboard OCR, I'd avoid reconstructing every dollar transaction purely from killfeed events.

Instead, treat cash observations as authoritative snapshots and use the event journal to explain changes between snapshots.

For example:

```text
Round 8, freeze time:

Player A: $4,800
Player B: $3,200
Player C: $6,500
Player D: $2,100
Player E: $1,400
```

Store the observation:

```text
CashObservation {
    match_id
    round_id
    player_id

    amount

    observed_at
    confidence

    phase = FREEZE_TIME
    source = SCOREBOARD_OCR
}
```

I would actually maintain two types of money observations:

**Current cash:** Any observed balance during the match.

**Buy-phase cash:** A snapshot specifically associated with the beginning of the purchasing phase.

This matters because kill rewards can change cash during the round, and the next purchase recommendation should use an appropriately fresh observation.

For example:

```text
Round 8:
    14:02:10 - $3,200
    14:02:16 - $3,500
```

The $300 difference could be a kill reward, but you shouldn't assume that without supporting evidence.

The journal can record the cash delta and correlate it with observed kills.

This also gives you a way to validate your economy rules against actual money.

### A useful consistency check

At round transitions:

\[
C_{next} = C_{current} - Spending + Rewards
\]

Compare your predicted result against the next observed scoreboard value.

When they disagree, investigate:

- Missed purchases.
- Unrecognized kill rewards.
- Incorrect kill attribution.
- Bomb planting or defusing rewards.
- Round outcome bonuses.
- OCR mistakes.

Over time, you can build a very good understanding of how reliably your reconstruction works.

I would make discrepancies first-class records rather than silently adjusting the balance.

---

## 9. Use the scoreboard as an independent validation source

There is another opportunity here.

Your scoreboard OCR pipeline already needs to recognize player names, money and probably K/D/A.

Use it to cross-check the killfeed.

For example:

Before an event:

```text
Player A:
    Kills: 8
    Deaths: 4
```

After an event:

```text
Player A:
    Kills: 8
    Deaths: 5
```

This corroborates that Player A died.

Similarly, if your killfeed recognizes a killer, their kill count increasing can corroborate that observation.

This is not a replacement for the killfeed, because scoreboard counters don't tell you exactly who killed whom or with what weapon.

But it is a useful independent signal.

I would also use this to resolve ambiguous OCR:

```text
Killfeed:
    killer = Enemy A
    victim = UNKNOWN

Scoreboard delta:
    Player B deaths +1

Candidate:
    Enemy A killed Player B
```

Provided the timing and other observations agree, you have a much stronger inference.

Be careful with simultaneous trades: multiple kills can happen between scoreboard samples. Don't pair independent kill/death counter increments arbitrarily.

---

## 10. Offline demo parsing is your calibration mechanism

This is particularly valuable for your project.

The current Awpy reference documents the following events:

- `player_death`
- `player_team`
- `player_spawn`
- `item_purchase`
- `item_pickup`
- `item_equip`
- `round_start`
- `round_end`
- `round_freeze_end`

These are precisely the kinds of events that can validate your live state reconstruction. ([Awpy documentation](https://awpy.readthedocs.io/en/latest/reference.html))

Some parser implementations also expose item-drop events, although pickup/drop event availability is not guaranteed in every demo. ([demoinfocs Go documentation](https://pkg.go.dev/github.com/markus-wa/demoinfocs-golang/v6/pkg/demoinfocs/events))

I would use this to construct a proper evaluation dataset.

For every match:

| Live reconstruction | Demo ground truth |
|---|---|
| Detected kill | Actual kill |
| Recognized killer | Actual attacker |
| Recognized victim | Actual victim |
| Weapon icon | Actual killing weapon |
| Death state | Actual death |
| Weapon purchase inference | Actual purchase event |
| Weapon pickup inference | Actual pickup event |
| Halftime side assignment | Actual player-team state |
| Round transitions | Actual round events |

Then calculate:

- Kill detection recall.
- Kill detection precision.
- Killer identification accuracy.
- Victim identification accuracy.
- Weapon recognition accuracy.
- Duplicate event rate.
- Player identity resolution accuracy.
- Inventory reconstruction accuracy.
- Money prediction error.

I would pay particular attention to inventory reconstruction accuracy.

A killfeed detector that correctly recognizes 99% of kills could still produce a very unreliable economy model if it incorrectly assumes that players retained or lost weapons.

You want to measure those errors separately.

You also have a useful option to delete the original demos after parsing while retaining the normalized event data and evaluation results.

---

# 11. What I would actually build first

I'd resist implementing the entire weapon ownership system immediately.

There are several levels of confidence, and you should establish the reliable foundation before attempting to infer more complicated equipment transfers.

My proposed implementation order:

| Priority | Component | Deliverable |
|---|---|---|
| 1 | Match state | Match ID, round ID, phase, score, team sides |
| 2 | Player registry | Ten players, stable identities, aliases |
| 3 | Killfeed detector | Detect new rows from screen captures |
| 4 | Killfeed recognition | Killer, victim, weapon, metadata |
| 5 | Event deduplication | Exactly one normalized event per death |
| 6 | Player lifecycle | Alive/dead state per round |
| 7 | Cash observations | Per-player money snapshots |
| 8 | Weapon observations | Known weapon use and probable possession |
| 9 | Round reconciliation | Determine which equipment may have survived |
| 10 | Economy projection | Current and next-round economic state |

The first usable version should already be able to answer:

```text
ROUND 8 — CT

PLAYER STATUS

Player A
    Alive
    AK observed
    $4,800

Player B
    Dead
    Killed by Enemy C (AK47)
    $3,200

Player C
    Alive
    AWP observed
    $6,500

Player D
    Alive
    No primary confirmed
    $2,100

Player E
    Dead
    Killed by Enemy D (M4A4)
    $1,400

TEAM EQUIPMENT

Confirmed:
    1 AWP
    1 AK47

Potentially recoverable:
    1 AK47
    1 M4A4

Unknown:
    Player D's primary
```

Notice that I wouldn't immediately label the potentially recoverable weapons as saved.

That distinction prevents your subsequent buying recommendations from being based on fictional inventory.

## 12. One final architectural suggestion: separate facts from estimates

I would formalize this distinction throughout the system.

For every relevant property, have something equivalent to:

| Classification | Example |
|---|---|
| Observed | Player B has $3,200 |
| Observed | Enemy A killed Player B |
| Observed | Enemy A used AK47 |
| Derived | Player B is dead |
| Inferred | Enemy A probably still has an AK |
| Inferred | Player B's AK might have been recovered |
| Unknown | Which teammate currently holds that AK |

You can also attach confidence to each individual property instead of one confidence score for the entire player.

For example:

```text
Player A:
    alive:
        value = true
        confidence = 1.00

    cash:
        value = 4800
        confidence = 0.99

    primary:
        value = AK47
        confidence = 0.85

    helmet:
        value = unknown
        confidence = 0.00
```

The confidence values above are illustrative, not calibrated probabilities.

The benefit is that the economy planner can make decisions based on the reliability of its inputs.

For example, it might recommend a slightly different buy when it knows there is a 90% chance that a teammate retained an AK versus when that is merely a speculative possibility.

---

## My overall assessment

Your killfeed-driven approach is a good foundation. I would make three changes to the original idea:

1. Use a match-scoped player registry with stable team identity, aliases and separately tracked CT/T sides.
2. Treat each killfeed row as an immutable event observation, and derive player death and weapon-use facts from it.
3. Track weapon possession independently of player death, with explicit uncertainty around drops and recovery.

The most important distinction is between **a player's life state, a weapon's existence, and a weapon's ownership**. They are related, but they are not the same thing.

Once these are separate, the economy planner has a much cleaner foundation. It can know who died, which weapons were observed, what equipment is likely available, and where the remaining uncertainty lies.

I would prioritize getting the first six components working reliably before introducing sophisticated weapon-transfer inference. That gives you a useful system early without making the economy calculations dependent on assumptions that the available live data cannot actually prove.


---


OCR:

chatgpt:

# OCR architecture for the CS2 HUD pipeline

Knowing that you're using PP-OCRv6 changes the recommendations somewhat. It gives us a concrete model family to optimise around instead of choosing an OCR framework first and trying to adapt everything to it.

I would keep MNN as a serious candidate. In fact, there is already an integration path worth investigating: RapidOCR supports PP-OCRv6 models in MNN format, including detection and recognition models. Its current model documentation lists MNN as a supported engine for the relevant model tiers. [rapidai.github.io](https://rapidai.github.io/RapidOCRDocs/main/en/model_list/?utm_source=chatgpt.com)

My preferred architecture would have five distinct stages:

1. Frame capture and coordinate normalisation.
2. Cheap killfeed change detection.
3. Killfeed row segmentation and icon recognition.
4. PP-OCRv6 text recognition.
5. Event validation and deduplication.

The important design decision is that **PP-OCRv6 should not necessarily be responsible for detecting everything in every frame**. Your killfeed is a known, structured UI element. We can exploit that structure to eliminate a lot of unnecessary inference.

## 1. PP-OCRv6: Small versus Medium

First, some concrete information about the models.

PP-OCRv6 has three tiers, with Small intended for mobile/desktop use and Medium for higher-accuracy server scenarios. Both support English and a broad range of Latin-script languages. The models use the PPLCNetV4 backbone, with different detection and recognition architectures. [paddleocr.ai](https://www.paddleocr.ai/latest/en/version3.x/algorithm/PP-OCRv6/PP-OCRv6.html?utm_source=chatgpt.com)

The relevant published model sizes are:

| Model | Small | Medium |
|---|---:|---:|
| Text detection | 9.6 MB | 59.4 MB |
| Text recognition | 20.4 MB | 73.3 MB |
| Detection Hmean | 84.1% | 86.2% |
| Recognition accuracy | 81.3% | 83.2% |

These are PaddleOCR's internal multi-scenario benchmark results, not CS2 HUD accuracy measurements. They should be treated as relative model comparisons, not predictions of how accurately the models will read your killfeed. [paddleocr.ai](https://www.paddleocr.ai/main/en/version3.x/module_usage/text_detection.html?utm_source=chatgpt.com)

### My initial recommendation

I'd start with PP-OCRv6 Small for both stages.

There are two reasons:

First, your input is unusually constrained. You aren't trying to OCR arbitrary documents, images or screenshots. You know where the text comes from, what it looks like, and roughly which characters you expect.

Second, your principal challenge isn't extracting paragraphs of text. It's accurately recognizing short player names under varying rendering conditions.

A relatively small recognition model might already perform very well after correct cropping.

However, I would not rule out Medium, particularly for recognition.

An important consideration is that PP-OCRv6 Small and Medium have relatively large recognition dictionaries. The model's recognition stage isn't just the neural network forward pass; decoding the output also has a cost. That cost can remain CPU-side even when neural inference is offloaded to the GPU. An independent benchmark has specifically identified CPU preprocessing and CTC decoding as significant parts of end-to-end PP-OCRv6 latency. [inference-models.roboflow.com](https://inference-models.roboflow.com/models/pp-ocrv6/?utm_source=chatgpt.com)

I would test these configurations:

| Configuration | Detection | Recognition |
|---|---|---|
| A | Small | Small |
| B | Medium | Medium |
| C | No neural detector | Small |
| D | No neural detector | Medium |

C and D are especially interesting.

We might discover that we don't need a general-purpose text detector at all for the killfeed.

I would also consider a fallback strategy:

- Small recognition runs first.
- If a name is ambiguous or has insufficient confidence, Medium reprocesses that particular crop.
- If Medium remains uncertain, leave the event unresolved for later reconciliation.

This allows you to keep the typical processing cost low without sacrificing accuracy on difficult names.

One caveat: PP-OCRv6's generic character dictionary is not necessarily ideal for gaming usernames containing unusual Unicode characters, clan tags or decorative symbols. I would build a small dataset of actual competitive-match player names early. That dataset will be more useful for choosing the model than generic OCR benchmarks.

---

## 2. MNN and GPU inference

Your concern about old CPUs is reasonable.

If your friends have GTX 1080s and relatively weak CPUs, moving neural inference to the GPU is worth investigating.

MNN supports several execution backends:

- CPU
- CUDA
- Vulkan
- OpenCL
- Metal

Its current documentation rates CUDA as supported, OpenCL as supported, and Vulkan as supported. [GitHub](https://github.com/alibaba/MNN/blob/master/README.md?utm_source=chatgpt.com)

For your target hardware, I would test these:

| Backend | Priority | Reason |
|---|---|---|
| MNN CUDA | High | Native NVIDIA GPU inference |
| MNN Vulkan | High | Alternative GPU execution path |
| MNN CPU | High | Baseline and fallback |
| MNN OpenCL | Medium | Another GPU backend worth benchmarking |

### Specific consideration: GTX 1080

The GTX 1080 is Pascal architecture.

It has CUDA capability, but it does not have Tensor Cores. Consequently, don't assume that CUDA execution will behave like inference on a modern RTX GPU.

MNN's CUDA backend is available, but its existence alone doesn't guarantee that a particular network will outperform its CPU implementation on every device.

There is also a build consideration: MNN's CUDA backend is not enabled by default. You need to build it with `MNN_CUDA=ON`. The Windows build instructions additionally specify shared-library and runtime configuration requirements for CUDA. [GitHub](https://github.com/alibaba/MNN/wiki/engine?utm_source=chatgpt.com)

I would therefore avoid distributing a single generic MNN binary and assuming that every machine will have the same capabilities.

### Keep inference sessions alive

Your idea of loading the models once and keeping them resident is correct.

The desired lifecycle should be:

```text
Application startup
    |
    v
Hardware/backend detection
    |
    v
Load PP-OCRv6 models
    |
    v
Create inference sessions
    |
    v
Warm up models
    |
    v
Wait for inference requests
    |
    +---- Frame detection
    |
    +---- Recognition request
    |
    +---- Batch recognition request
    |
    v
Application shutdown
    |
    v
Release sessions and resources
```

You don't want model initialisation, model conversion, GPU compilation or session creation happening during a match.

The runtime should expose something like:

```text
OCRRuntime {
    backend
    device

    detector_model
    recognizer_model

    detection_session
    recognition_session

    ready
}
```

The model should also expose its actual active backend. A silent CPU fallback when you thought you were running CUDA would make benchmarking results misleading.

### An important GPU scheduling consideration

There is one tradeoff I wouldn't overlook.

CS2 and your OCR inference are sharing the same GPU.

Even when the GPU has plenty of VRAM, neural inference consumes GPU execution resources.

Your desired result isn't simply maximum OCR throughput. It is:

- No visible CS2 frame-time degradation.
- Low CPU contention.
- Fast enough OCR processing.
- Predictable response times.

For this reason, I would make GPU inference asynchronous and only submit work when needed.

Also, don't automatically send every captured frame to the GPU. The cheap detection stage should handle that.

---

## 3. Resolution handling: don't normalise everything to 1080p

This is something I'd be fairly strict about.

I would not resize the entire captured game image to 1920×1080 before extracting the killfeed.

It introduces unnecessary interpolation, can distort unusual aspect ratios, and can degrade small text.

Instead, separate coordinate normalisation from image resampling.

### Capture coordinate system

First identify the actual CS2 viewport inside the captured image.

For example:

```text
Capture:
    2560 × 1440

Game viewport:
    x = 0
    y = 0
    width = 2560
    height = 1440
```

For another player:

```text
Capture:
    3440 × 1440

Game viewport:
    x = 0
    y = 0
    width = 3440
    height = 1440
```

And a windowed capture might look like:

```text
Capture:
    1920 × 1080

Game viewport:
    x = 120
    y = 80
    width = 1680
    height = 960
```

The application should know the viewport rectangle rather than assuming the entire captured image is the game.

If using OBS, use the actual OBS capture frame dimensions and content rectangle. If using native Windows capture, obtain the game's client rectangle.

### Normalised ROI coordinates

Define the killfeed region relative to the viewport:

```text
KillfeedRegion {
    anchor = TOP_RIGHT

    x_offset_from_right = ...
    y_offset_from_top = ...

    width = ...
    height = ...
}
```

Or represent it using normalised coordinates:

\[
x_n = \frac{x}{W}
\]

\[
y_n = \frac{y}{H}
\]

Where \(W\) and \(H\) are the viewport dimensions.

The ROI is then derived from the actual capture dimensions.

However, there is a catch: HUD scaling is configurable in CS2 through `hud_scaling`. Valve exposes this as a HUD-wide scaling setting. [Liquipedia](https://liquipedia.net/counterstrike/Game_settings?utm_source=chatgpt.com)

Therefore, relative coordinates alone won't guarantee that every player's killfeed has identical dimensions.

I would introduce a small calibration mechanism.

### ROI calibration

On first launch:

1. Detect the game viewport.
2. Determine the aspect ratio.
3. Locate the approximate top-right killfeed region.
4. Search for known visual anchors, particularly weapon icons.
5. Refine the ROI boundaries.
6. Save a capture profile.

For example:

```text
CaptureProfile {
    resolution: 3440x1440
    viewport: 3440x1440

    aspect_ratio: 2.3889
    hud_scale: unknown

    killfeed_roi: {
        x: ...
        y: ...
        width: ...
        height: ...
    }

    calibration_confidence: 0.98
}
```

The saved profile should be invalidated if the resolution, viewport, or detected HUD geometry changes.

You could also support multiple profiles for people switching between fullscreen and windowed mode.

### What gets resized?

I would use two separate image paths:

**Detection path**

Take the ROI, convert to grayscale and downscale aggressively.

This image is only used to establish whether something has changed.

**Recognition path**

Take the original-resolution ROI and extract the relevant individual name crops.

Only resize the individual crops according to the PP-OCRv6 recognizer's preprocessing requirements.

This way, 720p captures don't unnecessarily lose detail, and 4K captures don't force the recognition model to process an enormous image.

I would not upscale the entire 720p frame either. Upscaling should happen only when the actual text crop is too small for the recognizer's normal input geometry.

---

## 4. The cheap detection pass: use computer vision before neural detection

This is where I think you can save the most resources.

Your proposed vectorizer/tool idea is worth exploring, although I would initially implement this with straightforward image processing rather than introducing another ML model.

There is no reason to invoke PP-OCRv6 just to determine whether the killfeed changed.

The HUD is relatively static, and the killfeed appears in a predictable region.

### Proposed detection pipeline

```text
Captured game frame
        |
        v
Extract killfeed ROI
        |
        v
Convert to grayscale
        |
        v
Downscale to small working image
        |
        v
Compare with previous frame
        |
        v
Detect changed regions
        |
        +------ No meaningful change
        |             |
        |             v
        |          Discard
        |
        +------ Meaningful change
                      |
                      v
              Identify row bands
                      |
                      v
              Match known icons
                      |
                      v
              Construct candidate events
                      |
                      v
              PP-OCR recognition
```

The cheap pass could use:

**1. Frame differencing**

Compare the current ROI against the preceding ROI.

\[
D(x,y) = |I_t(x,y)-I_{t-1}(x,y)|
\]

Threshold the difference and calculate the proportion of changed pixels.

This detects the appearance of new killfeed entries.

**2. Row occupancy detection**

The killfeed entries occupy horizontal bands.

Detect horizontal regions containing visual content and identify potential rows.

You don't need to recognise text at this stage.

**3. Template matching**

Search for known weapon icons and other distinctive killfeed symbols.

This provides structural information about the row before OCR.

**4. Temporal consistency**

Compare detected rows with previously observed rows.

If the same row remains visible, don't trigger another recognition request unnecessarily.

### Sampling frequency

I would not start with one capture every three seconds.

Killfeed events are relatively short-lived, and multiple kills can accumulate in the same interval. You want to capture the intermediate feed states, especially during fast multi-kills.

I'd start with:

| Operation | Initial frequency |
|---|---:|
| Cheap ROI change detector | 4 Hz |
| Detailed row analysis | On detected changes |
| PP-OCR recognition | On new candidate rows |
| Scoreboard OCR | On demand / periodic |
| GSI state updates | Event-driven |

At 4 Hz, the cheap detector operates every 250 ms.

That is still a very light operation if you're comparing a relatively small, downscaled ROI rather than the full screen.

You can subsequently test 2 Hz on lower-end machines and increase the sampling frequency when rapid changes are detected.

I would also maintain a small ring buffer of recent ROI images. That helps with event bursts and delayed recognition processing.

### Why not use PP-OCR detection here?

Because text detection and event detection are two different things.

PP-OCRv6 detection finds text regions. It doesn't understand whether a new killfeed row has appeared.

You already know approximately where the killfeed is, and the actual event layout has strong visual anchors.

I would reserve the neural text detector for situations where programmatic segmentation cannot confidently identify the name regions.

---

## 5. Weapon icons: this is where VPK extraction becomes particularly useful

I like this idea.

The killfeed isn't just text. It contains a collection of visual symbols that have a finite set of possible values.

For example:

- AK-47
- M4A4
- M4A1-S
- AWP
- SSG 08
- MP9
- MAC-10
- USP-S
- Glock
- Desert Eagle
- Knife variants
- Grenade-related kills

And additional metadata:

- Headshot
- Wallbang
- Through smoke
- No-scope
- Attacker in air
- Flash-related indication

There is no reason to send every one of these through a general OCR recognizer.

### Extract the icons from the game assets

I would investigate CS2's VPK resources using a Source 2 asset viewer/extractor.

The objective is to obtain:

```text
assets/
    killfeed/
        weapons/
            ak47
            m4a4
            awp
            deagle
            ...
        modifiers/
            headshot
            wallbang
            smoke
            noscope
            ...
```

I would not assume every icon exists as an individual PNG.

Some UI assets may be represented through other resource formats, materials or fonts, so extraction needs to inspect the actual resources rather than only search for image filenames.

If the exact killfeed glyphs aren't directly extractable, screenshot-derived templates are a perfectly viable fallback.

### Template matching

For each known icon, maintain a template.

```text
IconTemplate {
    icon_id
    category

    source_width
    source_height

    image
    alpha_mask

    scale_variants[]
}
```

You can then compare detected visual regions against your templates.

I would start with OpenCV's normalized correlation matching or masked matching, depending on how the assets are represented.

However, I would not rely on one exact pixel-perfect comparison.

Different resolutions, anti-aliasing, HUD scaling and capture pipelines can alter the icon's appearance.

Use multiple scales and possibly grayscale representations.

The key advantage is that you know what you're searching for.

Rather than asking a recognition model what a weapon symbol represents, you can classify it against a known, finite collection of weapon symbols.

### Icons can also delimit the text

This is probably even more useful than icon classification itself.

Consider a killfeed row:

```text
KillerName    [weapon icon]    VictimName
```

The exact positions vary with name length, but the weapon icon provides a useful anchor.

Once you locate it, you can determine the approximate boundaries of the killer and victim text regions.

That gives you:

```text
KillfeedRow {
    killer_region
    weapon_region
    victim_region

    special_icon_regions[]
}
```

Your recognition stage then gets much cleaner input.

This directly addresses your concern about weapon icons leaking into the player's name bounding box.

Instead of asking PP-OCR to distinguish text from a neighbouring icon after the fact, we can prevent that icon from entering the recognition crop in the first place.

If you still use PP-OCR detection, apply a post-processing stage that intersects its detected polygons with the expected name regions and rejects boxes overlapping known icon areas.

---

## 6. Recognition: don't feed the entire killfeed into PP-OCR

I'd make the recognition request operate on individual text crops.

For example, one screenshot could contain three new kills:

```text
Killfeed ROI
    |
    v
Row segmentation
    |
    +---- Row 1
    |       |
    |       +---- Killer crop
    |       +---- Victim crop
    |
    +---- Row 2
    |       |
    |       +---- Killer crop
    |       +---- Victim crop
    |
    +---- Row 3
            |
            +---- Killer crop
            +---- Victim crop
```

Those crops can be submitted as a recognition batch.

This is preferable to executing a complete detection-plus-recognition pipeline separately for every row.

It also means that the recognizer can receive consistent, narrowly cropped inputs.

### Recognition output

I would preserve the raw OCR output:

```text
RecognizedText {
    raw_text
    confidence

    crop_bounds

    model_tier
    backend

    timestamp
}
```

Then perform player resolution separately:

```text
PlayerResolution {
    raw_text

    canonical_player_id?
    matched_alias?

    match_confidence
    candidate_player_ids[]
}
```

For instance:

```text
OCR output:
    "Xx_Rush_X"

Known player:
    "xX_Rush_Xx"

Resolution:
    Player 3
    confidence = 0.97
```

Don't silently modify the OCR output during fuzzy matching.

Keeping the raw recognition and the identity-resolution result separate will make debugging much easier.

### Exploit the known roster

This is another way to reduce errors.

During a competitive match, you normally have ten players.

Once the scoreboard has established their canonical identities, you have a known vocabulary of possible player names.

You can use that knowledge to validate OCR results.

For example:

```text
Recognized:
    PlayerA_123

Known candidates:
    PlayerA_123
    PlayerB_123
    PlayerC_123
```

If the OCR result is ambiguous between two known players, the roster can help resolve it.

However, keep this as a secondary interpretation step, not a way of forcing every OCR result to match an existing player.

Unknown names should still be allowed.

---

## 7. Color recognition and team identification

You mentioned distinguishing your team from the enemy using blue/red name colors.

I would absolutely incorporate color information, but I would be careful about treating it as a stable two-colour classification problem.

CS2 supports player-specific HUD colors and teammate colours. Valve's October 2023 update introduced the Player Color HUD option and changed the default behaviour of player colours on Team ID. The game also exposes configurable HUD colour settings. [Steam Store](https://store.steampowered.com/news/posts/?enddate=1697147423\&feed=steam_community_announcements\&utm_source=chatgpt.com)

Consequently, there can be more than two relevant colours.

I would model color as an additional identity feature:

```text
PlayerVisualIdentity {
    player_id

    observed_text_colors[]

    typical_color
    color_confidence
}
```

At the start of the match:

1. Read the local player's team from GSI.
2. Establish the initial scoreboard roster.
3. Associate known players with their observed colour representations.
4. Observe killfeed names.
5. Update the player-colour mapping as additional evidence becomes available.

The useful distinction:

```text
Player identity:
    Player A

Match team:
    Team 1

Current side:
    CT

Visual colour:
    Blue
```

At halftime, the side changes, but the player identity and team membership do not.

### Don't hardcode blue = friendly and red = enemy

That mapping might work with a particular HUD configuration, but I wouldn't rely on it universally.

Also, the local player's HUD colour is not necessarily the same thing as the colour representation used for every other player.

Instead, derive the mapping from known team membership and observed UI colours.

Color can then corroborate the OCR result.

For example:

```text
OCR:
    "PlayerA"
    confidence = 0.92

Color:
    expected friendly
    confidence = 0.98

Roster:
    PlayerA belongs to local team
```

This gives you a stronger identity resolution than text recognition alone.

If OCR says PlayerA but the colour strongly suggests an opponent, flag the observation for reconciliation rather than silently accepting it.

---

## 8. The complete proposed pipeline

Putting the pieces together, this is the architecture I would aim for:

```text
                CS2 / OBS Capture
                       |
                       v
              Viewport Identification
                       |
                       v
              Killfeed ROI Extraction
                       |
             +---------+---------+
             |                   |
             v                   v
       Cheap CV Detector    ROI Ring Buffer
             |
             v
       Change Detection
             |
             v
       Row Segmentation
             |
             v
       Icon Template Matching
             |
             v
       Killfeed Structure
             |
       +-----+------+
       |            |
       v            v
   Name Crops    Icon Results
       |            |
       v            |
  PP-OCRv6 Rec      |
       |            |
       +------+-----+
              |
              v
       Event Normalization
              |
              v
       Player Resolution
              |
              v
       Deduplication
              |
              v
       Match Event Journal
              |
              v
       Current Match State
```

The general PP-OCRv6 detector would be an optional component, invoked when the programmatic segmentation cannot confidently identify text regions.

I would not put it in the normal hot path.

### Handling multiple stacked events

One particularly important part is recognizing that the same killfeed screenshot can contain:

- Previously recognized events.
- Newly appeared events.
- Events that were partially obscured or shifted.
- Events that have already disappeared.

The row segmentation stage should therefore return candidate rows, not immediately create kill events.

Each candidate should have an image fingerprint.

```text
KillfeedRowCandidate {
    fingerprint

    detected_at
    row_bounds

    icon_matches[]
    name_regions[]

    previous_observation_id?
}
```

When a new screenshot arrives, compare candidate rows with previously seen rows.

The rows can move vertically when new kills are added. Therefore, matching should be based on visual content and relative structure rather than absolute coordinates.

Once a genuinely new event is identified, submit its name crops to PP-OCR.

This is also where your ring buffer helps: you can retain a few seconds of ROI images and recover an earlier intermediate state when recognition is delayed.

---

## 9. A note on MNN and RapidOCR integration

I would investigate RapidOCR before implementing the PP-OCRv6 inference wrapper yourself.

The current RapidOCR model registry lists PP-OCRv6 Small and Medium detection and recognition models across several inference engines, including MNN. [rapidai.github.io](https://rapidai.github.io/RapidOCRDocs/main/en/model_list/?utm_source=chatgpt.com)

It gives you a convenient way to establish:

- Whether the converted models work correctly.
- Whether MNN produces equivalent recognition results.
- What preprocessing is expected.
- How recognition batching works.
- How model selection affects accuracy.

I would use it for the initial prototype and benchmarking.

For the eventual Electron application, I'd evaluate whether you want to:

- Keep RapidOCR as the inference integration.
- Use MNN's native API directly.
- Have a small dedicated OCR runtime process.

Given your interest in Go/Rust components, a native MNN integration is worth exploring once the pipeline is validated. It avoids introducing an unnecessarily large Python runtime into the final distribution.

Also, keep the OCR engine behind an interface:

```text
trait OcrEngine {
    fn initialize(config) -> Result
    fn recognize_batch(crops) -> Result
    fn backend_info() -> BackendInfo
    fn shutdown()
}
```

This leaves you free to compare MNN against ONNX Runtime or OpenVINO without rewriting the killfeed pipeline.

---

## 10. Benchmarking strategy

I agree with your idea of eventually having an agent help with A/B testing, but I'd establish a proper benchmark dataset first.

I would collect actual CS2 captures from your friends' machines, preserving the original resolution and capture conditions.

The dataset should cover:

| Variable | Test cases |
|---|---|
| Resolution | 1280×720, 1920×1080, 2560×1440, 3440×1440 |
| HUD scaling | Multiple settings |
| Capture method | OBS, native window capture |
| Killfeed | Single kills, double kills, multi-kills |
| Player names | Short, long, Unicode, clan tags |
| Weapon icons | All common killfeed weapons |
| Special icons | Headshot, wallbang, smoke, no-scope |
| Visual conditions | Fade transitions, partial rows, stacked rows |

I would specifically benchmark the following matrix:

| Model | Backend |
|---|---|
| PP-OCRv6 Small | MNN CPU |
| PP-OCRv6 Small | MNN CUDA |
| PP-OCRv6 Small | MNN Vulkan |
| PP-OCRv6 Medium | MNN CPU |
| PP-OCRv6 Medium | MNN CUDA |
| PP-OCRv6 Medium | MNN Vulkan |

Test detection and recognition independently.

For each configuration, measure:

**Performance**
- Model initialisation time.
- Warm inference latency.
- P50/P95 recognition latency.
- CPU utilisation.
- GPU utilisation.
- VRAM consumption.
- Peak memory consumption.

**Game impact**
- Average FPS.
- 1% low FPS.
- Frame-time variance.
- CPU contention during intensive rounds.

**Recognition quality**
- Exact killer identification accuracy.
- Exact victim identification accuracy.
- Character error rate.
- Weapon identification accuracy.
- Duplicate event rate.
- Missed event rate.

The game-impact metrics are particularly important. A configuration that OCRs everything in 5 ms but introduces noticeable frame-time spikes is not a good result.

MNN's CPU backend also deserves a fair comparison. Its documentation rates AVX2 CPU execution as strongly optimised and SSE4.1 as supported, so CPU performance will vary considerably between your friends' older machines. [GitHub](https://github.com/alibaba/MNN/blob/master/README.md?utm_source=chatgpt.com)

I would include thread-count tuning, starting with one or two inference threads. Don't let OCR consume every available CPU core just because it can.

---

# My recommended initial configuration

This is what I would implement as the first working version:

| Component | Initial implementation |
|---|---|
| Frame capture | Existing OBS/native capture |
| Viewport handling | Dynamic viewport rectangle |
| Coordinates | Normalised ROI anchors |
| Image preprocessing | OpenCV |
| Cheap detection | Grayscale image differencing |
| Detection frequency | 4 Hz |
| Row segmentation | Image processing + templates |
| Weapon recognition | VPK-derived templates |
| Special icon recognition | Template matching |
| Text detection | Optional PP-OCRv6 Small |
| Text recognition | PP-OCRv6 Small |
| Runtime | MNN |
| GPU backend | CUDA, with Vulkan as alternative |
| CPU fallback | MNN CPU |
| Recognition batching | Multiple new rows per request |
| Identity resolution | Player registry + fuzzy matching |
| Deduplication | Row fingerprints + round/player identity |
| Persistence | Raw observations + normalized events |

I would keep PP-OCRv6 Medium available as a second-stage recognizer for ambiguous names, rather than loading it as the primary model immediately.

There is one optimization I would investigate early: **recognition-only inference using manually extracted name crops**. We may discover that PP-OCRv6's detection model is entirely unnecessary for killfeed processing.

That could eliminate a substantial amount of compute, especially on older CPUs.

## One final consideration: your actual optimization target

I would distinguish three performance budgets:

| Pipeline | Desired characteristic |
|---|---|
| Frame monitoring | Extremely cheap, continuous |
| Row segmentation | Cheap, only when changes occur |
| OCR recognition | More expensive, asynchronous, event-driven |

The recognition pipeline does not need to run at 60 FPS. It only needs to process new events reliably and quickly enough that they can be incorporated into the current match state.

A few killfeed rows arriving together can be processed as a batch.

This is a good workload for an inference engine with persistent model sessions.

**My strongest recommendation is to build the programmatic killfeed segmentation before investing heavily in OCR detection.** The more structure you extract from the known CS2 HUD, the less work PP-OCR needs to do. That should benefit both your friends' older CPUs and their GTX 1080s.

Useful starting references:

- [PP-OCRv6 architecture and model information](https://www.paddleocr.ai/latest/en/version3.x/algorithm/PP-OCRv6/PP-OCRv6.html)
- [RapidOCR model registry](https://rapidai.github.io/RapidOCRDocs/main/en/model_list/)
- [MNN inference backends](https://github.com/alibaba/MNN/wiki/backend)
- [MNN build configuration](https://github.com/alibaba/MNN/wiki/engine)

These should give you a concrete foundation for the OCR runtime without prematurely committing to a particular execution backend.

---

Claude:

I'll check the current OCR model options, GTX 1080 GPU support and how the killfeed looks before answering.

My main change: **you probably don't need a detection model**. The killfeed is a fixed HUD element, and its layout, colours and timings are defined in the game's `huddeathnotice` files, which [another project already reads](https://github.com/sidcarrollworks/CSGODOT/pull/138). I haven't written any ADRs, and I didn't cover colour as a signal before, so it's included here.

## Pipeline

**crop → find rows → match icons → cut out names → recognise**

**Capture and scaling.** Crop first, then scale only the crop to its size at 1080p. Scale by frame height and anchor to the top right, which covers 720p through ultrawide. Capture the game source, not the OBS canvas, which may already be downscaled, and handle stretched 4:3. For HUD scale and safe zone, calibrate once per PC by matching an icon at several sizes. Also avoid sending full-frame screenshots over OBS's WebSocket, since the image encoding costs CPU.

**Gate.** Check for changed pixels plus a row-shaped plate or border, and lean towards triggering: a false alarm is cheap, a lost kill isn't. A row lasts 5 s, or 7.5 s when you're in it, and rows slide up as older ones leave. So check once or twice a second, and track rows by their content rather than their position.

**Icons before names.** This solves your leakage problem. Template-match the icons first, and the names are the text left between them. You'll find them under `icons/equipment/` and `hud/deathnotice/` in the game's VPKs, and one repository extracts the vector versions automatically. Watch lookalike pairs such as M4A4 and M4A1-S, and treat a small gap between the top two matches as low confidence.

**Colour.** It tells you CT or T, not friend or enemy. Compare it with your team in GSI, sampling only the bright text pixels. Your own kills get a red ring and your deaths a dark red background, which is a useful check on your own name.

## Recognition

MNN is the runtime, so you still have to pick the model. PP-OCRv6 handles Chinese, English, Japanese and Latin-script languages, but that list has no Cyrillic, so add a Cyrillic model for those names.

- Run recognition only, on the name strips, with a few fixed input widths so the GPU backend isn't constantly re-tuning.
- Cache each name's image. The same name renders nearly identically, so once you've seen all ten, image matching can replace most OCR calls.
- If accuracy is poor, fine-tune on synthetic killfeed rows made with the game's font and icons.

## CPU or GPU

These models are small (PP-OCRv5's mobile recogniser is 16 MB), so VRAM space is unlikely to be the problem. Contention is. I'd **try CPU first**, on one low-priority thread, because a few short strips every few seconds is very little work.

For the 1080s, note that anything built against CUDA 13 drops Pascal cards. Use MNN's OpenCL or Vulkan backend, or stay on CUDA 12.

In the A/B test, have the agent measure **the game's frame times and 1% lows** (PresentMon can record them), not just OCR speed. A fast GPU pass that causes a stutter mid-fight is worse than a slower CPU one.

## What to build first

Take screenshots at each friend's settings and get the crop and icon matching working on those, with no OCR at all. That already gives you weapons, modifiers, row colours and name strips, and it will show whether the fixed-layout approach holds before you commit to any model.

No, you don't. The recognition model just takes an image of one line of text and returns a string with a score. It doesn't care who drew the box, and v6 recognition ships as its own model, separate from detection.

They're paired by default because in a document or photo you don't know where the text is. In the killfeed you mostly do:

1. The row finder gives you each row's rectangle.
2. Icon matching gives you where every icon starts and ends inside it.
3. What's left between the icons is a name.
4. Crop it with a small margin, resize to 48 px high keeping the aspect ratio, pad the width, and send it to recognition.

A text detector can easily box an icon together with the name next to it, which is the leakage you described. Cutting at the icon edges avoids that.

This depends on your crops being consistent: one name each, tight, with the same padding every time. When there's an assister, also template-match the `+` and split there.

I'd still keep the v6 tiny detector around for comparison. Run both methods on the same screenshots, and if fixed-layout cropping breaks on some friend's HUD setup, it's your fallback.

**Staying on v6**

Use **small** as your starting recogniser. Tiny is the lightest, with 49 languages, and the one it drops is Japanese. Neither officially covers Cyrillic, but you don't need v5 for that: there are community v6 Cyrillic fine-tunes with ONNX exports, which you'd convert to MNN. They were trained for printed and handwritten text, so test them on real killfeed crops first.
