# CS2 economy decision model

The central problem is that CS2 has an individual economy but a team-level buying decision. Optimising only for the player who currently has the most money is insufficient. You need to optimise the team's expected round strength while preserving its ability to buy in subsequent rounds.

I would model this as a small **team economy planner** with three separate responsibilities:

1. Reconstruct each player's actual economic position, including money, equipment, and saved weapons.
2. Evaluate possible team buying plans, including zero, one, or multiple weapon drops.
3. Estimate the consequences of each plan over the next two or three rounds, not just the current round.

There is one important GSI limitation to account for immediately: **a normal player's GSI feed does not provide the money and equipment state of every teammate.** The `allplayers_state` and `allplayers_weapons` components are intended for spectator/observer contexts. Your own `player_state` and `player_weapons` are available, but you will need another source for complete teammate information. [muratoncu.com](https://muratoncu.com/writing/reading-cs2-and-dota-2-with-game-state-integration?utm_source=chatgpt.com)

This means the planner should support incomplete information from the beginning. It should distinguish confirmed money, estimated money, and unknown money rather than pretending every teammate's economy is known.

# CS2 economy and drop logic: research and proposed decision model

You're right about the OCR. That removes the main limitation I initially identified: teammate cash can be treated as directly observed data. I would use OCR for the entire scoreboard and GSI for game phase, local player state, equipment and other available live information.

There is still a separate inventory-tracking problem, particularly identifying which teammates retained their weapons from the previous round. I'll cover that below.

My main recommendation is to build the planner around **candidate team buy configurations**, rather than a collection of individual recommendations such as "you can afford an AK" or "you should drop to player X".

A team can have enough collective money for an excellent buy while distributing it badly. Conversely, a team can have relatively little money but retain three rifles from the previous round and only need to purchase armour and utility.

The actual economic state is therefore:

- Available money for each player.
- Weapons and equipment already owned.
- Expected income after the current round.
- Whether purchased equipment is likely to survive.
- The financial cost of upgrading the current round.
- The effect on the team's next coordinated buy.

Let's establish the mechanics first.

## 1. Current CS2 economy rules

I checked the current economy references against CS2 game configuration and weapon data, including a guide updated on October 26, 2026, using CS2 build 2000935. There are several important details that older CS:GO economy guides get wrong or leave outdated. [Late Rotate](https://laterotate.com/en/guides/cs2-economy?utm_source=chatgpt.com)

### Regulation and match structure

Standard competitive is MR12:

| Parameter | Value |
|---|---:|
| Maximum regulation rounds | 24 |
| Rounds per half | 12 |
| Starting money per half | $800 |
| Maximum money | $16,000 |
| Rounds required to win | 13 |
| Standard overtime block | 6 rounds (MR3) |

Valve introduced this structure for Premier, Competitive and Majors. Overtime introduces a separate economy configuration, which matters when extending the planner beyond regulation. [Steam Store](https://store.steampowered.com/news/posts/?appids=730\&enddate=1695850172\&feed=steam_community_announcements\&utm_source=chatgpt.com)

### Team round rewards

These are the relevant standard bomb-defusal rewards:

| Round outcome | T reward | CT reward |
|---|---:|---:|
| Eliminate opposing team | $3,250 | $3,250 |
| Round ends by timer, no plant | — | $3,250 |
| Bomb explodes | $3,500 | — |
| Bomb defused | — | $3,500 |

There is an important additional CT mechanic introduced on July 15, 2025:

**Every CT receives an additional $50 for each T eliminated during the round, regardless of whether the CT team wins or loses.**

For example, five eliminated Ts generate an additional $250 for every CT. This makes CT-side economic recovery after losing rounds better than older economy calculators suggest. [Steam Store](https://store.steampowered.com/news/posts/?appgroupname=Counter-Strike%3A+Global+Offensive\&appids=730\&enddate=1753737365\&feed=steam_community_announcements\&utm_source=chatgpt.com)

### Loss bonus

The loss bonus levels are:

| Loss bonus level | Money per player |
|---|---:|
| 0 | $1,400 |
| 1 | $1,900 |
| 2 | $2,400 |
| 3 | $2,900 |
| 4 | $3,400 |

Each half starts at level 1, so losing the pistol round gives $1,900.

One important detail: a round win reduces the loss-bonus level by one rather than immediately resetting it. The current CS2 behaviour is described in the October 2026 economy research, which reports testing against match demos. Valve hasn't explicitly documented the complete transition rule in its update notes. [Late Rotate](https://laterotate.com/en/guides/cs2-economy?utm_source=chatgpt.com)

For your implementation, I would actually avoid depending on a reconstructed loss counter whenever possible.

The game displays the team's loss bonus on the scoreboard. Read that value directly when available. It is the authoritative input for calculating the current round's loss scenario. [Counter-Strike 2 Wiki](https://counterstrikewiki.com/Loss_Bonus?utm_source=chatgpt.com)

### Individual rewards

These are also relevant to buying decisions:

| Event | Reward |
|---|---:|
| Plant bomb | $300 to planter |
| Defuse bomb | $300 to defuser |
| T team loses after planting | +$600 per T |
| CT kills T | +$50 to every CT, per T killed |
| Normal rifle/pistol kill | $300 |
| Most SMG kills | $600 |
| Shotgun kills (Nova, MAG-7, Sawed-Off) | $900 |
| XM1014 kill | $600 |
| AWP kill | $100 |
| Knife kill | $1,500 |
| Team kill | -$300 |

The kill reward belongs to the player who made the kill. The additional CT elimination reward is separate and is shared across the CT team. [Counter-Strike 2 Wiki](https://counterstrikewiki.com/Kill_Award?utm_source=chatgpt.com)

There is another unusual exception worth implementing: a T who survives until the round timer expires without planting the bomb does not receive the normal loss bonus. This should be accounted for when calculating guaranteed next-round money. [Late Rotate](https://laterotate.com/en/guides/cs2-economy?utm_source=chatgpt.com)

### Full-buy benchmarks

I would use these as initial reference configurations, not rigid thresholds.

| Equipment | T | CT |
|---|---:|---:|
| Standard rifle | AK-47: $2,700 | M4A4: $2,900 |
| Kevlar + helmet | $1,000 | $1,000 |
| Smoke | $300 | $300 |
| Two flashes | $400 | $400 |
| Molotov / incendiary | $400 | $500 |
| Defuse kit | — | $400 |
| **Total** | **$4,800** | **$5,500** |

These are useful baseline full buys, although actual requirements vary according to roles and utility allocation. An AWP setup, for example, needs a different budget. [Late Rotate](https://laterotate.com/en/guides/cs2-economy?utm_source=chatgpt.com)

This already demonstrates why a single money threshold is inadequate.

A player with $4,500 and a saved AK is economically in a much better position than a player with $5,000 and no weapon.

---

## 2. Weapon drops and the Hero AK

First, some terminology.

### How donating weapons works

CS2 has a dedicated donation mechanic. By default, holding CTRL while purchasing a weapon allows you to donate it to a teammate without dropping your existing primary weapon.

This means a player can retain their own rifle and purchase another one for someone else.

The donation key is configurable. Valve introduced the feature in December 2020. [Steam Store](https://store.steampowered.com/news/posts/?appids=730\&enddate=1610650338\&feed=steam_community_announcements\&utm_source=chatgpt.com)

There is also a Dropped Weapons panel in the buy menu, introduced in April 2024. It displays weapons teammates have dropped in the buy zone and allows players to pick them up directly. [Steam Store](https://store.steampowered.com/news/posts/?appids=730%2C620%2C240%2C10%2C220%2C70%2C550%2C440%2C420%2C400%2C500%2C380%2C80%2C1840%2C300%2C30%2C4000%2C360%2C340%2C320%2C280%2C40%2C130%2C60%2C50%2C20%2C570%2C219%2C410%2C80822%2C80788%2C80762%2C80752%2C80747%2C80739%2C80633%2C5739%2C630%2C5952%2C5489%2C5268%2C81026%2C80923%2C5734%2C5724%2C5260%2C5149%2C5150%2C5141%2C5139%2C5138%2C5073%2C5051%2C5032%2C997%2C987%2C985%2C960%2C937%2C936%2C934%2C933%2C932%2C931%2C930%2C916%2C923%2C922%2C918%2C917%2C915%2C914%2C913%2C912%2C905%2C901%2C904%2C81061%2C5825%2C5722%2C995%2C906%2C1003\&enddate=1714516925\&feed=steam_community_announcements\&utm_source=chatgpt.com)

The important economic distinction:

**The person donating pays the full weapon price. The recipient receives the weapon without spending their own money.**

A drop is therefore an allocation of a player's purchasing power to another player.

### What exactly is a Hero AK?

HLTV defines a Hero [weapon] situation as one where a player buys or saves a weapon from the previous round while teammates save or buy the minimum, hoping that the player produces a big play.

The term is followed by the weapon name, hence Hero AK, Hero AWP, etc. [HLTV.org](https://www.hltv.org/news/38480/how-to-watch-counter-strike?utm_source=chatgpt.com)

The key concept is intentional economic asymmetry.

For example:

| Player | Buy |
|---|---|
| Player A | Hero AK + armour |
| Player B | Deagle |
| Player C | Deagle + armour |
| Player D | Pistol + utility |
| Player E | Pistol + utility |

Instead of trying to give everyone a mediocre buy, the team concentrates its purchasing power around one premium rifle.

This can be particularly useful when:
- The team cannot afford a coordinated full buy.
- One player is substantially better at exploiting a rifle advantage.
- There is an opportunity to punish an opponent's weak buy.
- A rifle was retained from the previous round.
- Buying multiple rifles would leave the team economically damaged next round.

There is an important distinction between two cases:

**Hero rifle bought for the current round:** costs money now and may disappear if the player dies.

**Hero rifle saved from the previous round:** the team already owns the weapon, so its immediate purchase cost is zero.

The second situation can make a Hero AK strategy substantially more economical.

Also, HLTV introduced dedicated economy filters in November 2026, including own buy, opponent buy, hero guns, post-pistol rounds and overtime. These are useful references for analysing professional-match performance under different economic situations. [HLTV.org](https://www.hltv.org/news/45946/economy-filters-added-to-stats-pages?utm_source=chatgpt.com)

## 3. The actual decision model

I would separate the problem into three questions:

1. What can we afford to put on the server this round?
2. Which distribution of weapons and equipment gives us the best chance of winning?
3. What happens to our economy if we lose?

The third question is what makes this substantially more interesting than a conventional buy calculator.

### 3.1 Reconstruct everyone's starting inventory

For every player, maintain something like this:

| Property | Description |
|---|---|
| Cash | Exact balance from scoreboard OCR |
| Primary | Weapon type, if owned |
| Secondary | Pistol |
| Armour | Current armour and durability |
| Helmet | Whether available |
| Defuse kit | CT equipment |
| Grenades | Individual remaining grenades |
| Alive last round | Whether equipment could have been retained |
| Weapon origin | Bought, saved, dropped or picked up |
| Inventory confidence | Confirmed, inferred or unknown |

The inventory is a starting point for the next buying decision.

For example:

| Player | Cash | Existing equipment |
|---|---:|---|
| A | $6,200 | AK, armour, smoke |
| B | $4,500 | Nothing |
| C | $2,900 | M4, armour |
| D | $2,200 | Deagle, armour |
| E | $1,100 | Nothing |

Looking exclusively at money, you might conclude that A and B should be the main buyers.

But that's misleading.

A already has a rifle. C already has a rifle. Those two players need to spend on utility or replace damaged/missing equipment.

B potentially needs a weapon, but can also buy other equipment himself.

D might be a good candidate for a drop.

E might be a poor candidate because receiving a rifle leaves almost no money for armour.

This is why the planner must reconstruct equipment before calculating purchasing power.

### 3.2 Calculate the next-round financial consequences

For every proposed buy configuration, calculate the cash position each player would have after the current round.

The basic formula is:

\[
C_{next,i} =
\min(16000,\ C_i-S_i+R_i)
\]

Where:

- \(C_i\): Current cash.
- \(S_i\): Money spent on personal purchases and donations.
- \(R_i\): Rewards received during the next round.

Calculate this separately for a round win and a round loss.

For a loss, \(R_i\) includes:

- Team loss bonus.
- Individual kill rewards.
- Bomb-plant reward, where applicable.
- The additional $600 T team award if the bomb was planted.
- CT shared elimination rewards.

For a win, use the relevant team win reward, individual kill rewards, planting/defusing rewards, and CT elimination rewards.

The actual calculation needs to distinguish T and CT, as well as the different round-ending conditions.

I would initially calculate three scenarios:

| Scenario | Assumption |
|---|---|
| Conservative loss | No kills, no plant, no extra income |
| Expected loss | Expected kills, realistic plant probability, CT elimination income |
| Win | Appropriate team rewards and expected individual income |

Do not treat hypothetical kills as guaranteed income.

The conservative scenario is especially useful for deciding whether a force buy is financially sustainable.

### 3.3 Saved weapons change the next-round calculation

Cash alone still isn't enough.

Suppose Player A has $3,000 after losing a round, but retains an AK.

Player B has $5,000 but no primary weapon.

Player A is arguably in a better purchasing position.

The next-round loadout cost for A excludes the AK. Player B must still purchase a rifle.

So I would calculate another metric:

**Next-round buy readiness.**

Conceptually:

\[
Shortfall_i =
\max(0,\ TargetBuyCost_i - ExistingEquipmentValue_i - AvailableCash_i)
\]

Here, `ExistingEquipmentValue` should represent the purchasing cost avoided by retained equipment, not its resale value.

For example, if the desired loadout costs $4,800 and the player already has a usable AK, they only need to finance the remaining $2,100 of equipment.

This is also why you should track retained armour, helmets, defuse kits and grenades, not just primary weapons.

One useful sanity check: Valve added an indicator to the buy menu showing the minimum money guaranteed for the next round. Your own calculation should agree with that indicator under the same assumptions. [Steam Store](https://store.steampowered.com/news/posts/?appids=730%2C620%2C240%2C10%2C220%2C70%2C550%2C440%2C420%2C400%2C500%2C380%2C80%2C1840%2C300%2C30%2C4000%2C360%2C340%2C320%2C280%2C40%2C130%2C60%2C50%2C20%2C570%2C219%2C410%2C80822%2C80788%2C80762%2C80752%2C80747%2C80739%2C80633%2C5739%2C630%2C5952%2C5489%2C5268%2C81026%2C80923%2C5734%2C5724%2C5260%2C5149%2C5150%2C5141%2C5139%2C5138%2C5073%2C5051%2C5032%2C997%2C987%2C985%2C960%2C937%2C936%2C934%2C933%2C932%2C931%2C930%2C916%2C923%2C922%2C918%2C917%2C915%2C914%2C913%2C912%2C905%2C901%2C904%2C81061%2C5825%2C5722%2C995%2C906%2C1003\&enddate=1714516925\&feed=steam_community_announcements\&utm_source=chatgpt.com)

---

## 4. Who should receive a weapon?

This is probably the most important part of the entire system.

I would not use a simple rule such as:

- Drop to the player with the least money.
- Drop to the player with the most kills.
- Drop to the player with the highest historical rating.

All three can produce bad decisions.

Instead, calculate the marginal value of giving each player a weapon.

### Recipient selection factors

I would initially use these factors:

| Factor | Importance | Reason |
|---|---|---|
| Current primary weapon | Very high | No point buying a second primary for someone who already has one |
| Cash available for armour/utility | Very high | A rifle without armour can be a poor loadout |
| Player's weapon-specific performance | High | Some players convert rifle advantages better |
| Role | High | Entry, lurker, anchor and AWP roles differ |
| Expected survival | Medium | A surviving player can retain the rifle |
| Historical performance | Medium | Useful for identifying consistent high-impact players |
| Current match performance | Low-medium | Current K/D is too noisy to drive purchasing alone |
| Next-round cash position | Very high | A drop can damage the donor's economy |

The distinction between weapon-specific performance and general performance is important.

Imagine you have two teammates:

- Player A has the highest overall rating.
- Player B has substantially better opening-duel conversion and is your designated entry player.

If the team needs a rifle for an aggressive opening, B may be the better recipient.

If the team needs a player to hold a key area and survive with the rifle, A might be preferable.

The best recipient is the player who creates the greatest expected improvement from receiving that particular weapon in that particular situation.

### An example: lowest money versus best recipient

Suppose two players need rifles.

| Player | Money | Performance | Situation |
|---|---:|---|---|
| A | $4,500 | Above average | No primary |
| B | $500 | Best player | No primary |

A dropped AK allows Player A to use their $4,500 on armour and utility.

Player B receives the same AK but cannot afford armour.

There are now two possible strategies:

**Strategy 1: Drop to A**

A receives an AK and can afford a strong supporting loadout. B stays on a pistol.

**Strategy 2: Drop to B**

B receives an AK and becomes the designated hero player. A buys a cheaper rifle or utility package.

Neither is universally correct.

Strategy 1 creates more balanced equipment. Strategy 2 concentrates the team's firepower in its best player.

The opponent's buy, the map position, player roles and the team's economic future determine which is preferable.

This is precisely the sort of situation where a decision engine is more useful than a fixed ranking.

---

## 5. One drop or two drops?

I would explicitly enumerate these configurations.

Assume two players need primary weapons.

| Configuration | Description |
|---|---|
| No drops | Both retain cheap purchases or save |
| One drop to A | A gets the premium rifle; B remains on a cheaper buy |
| One drop to B | B gets the premium rifle; A remains on a cheaper buy |
| Two drops | Both receive premium rifles |
| Hero buy | One player gets a rifle, everybody else invests minimally |
| Coordinated force | Multiple players buy affordable rifles and the team uses drops to fill gaps |

For each configuration, calculate:

1. Current team equipment strength.
2. Number of players with useful weapons.
3. Armour and utility distribution.
4. Individual spending.
5. Money remaining if the team loses.
6. Expected equipment retained into the following round.
7. Next-round full-buy readiness.

### My proposed decision rule

**Drop two weapons when:**

- Both recipients materially benefit.
- Both can afford complementary equipment.
- The donors can afford the purchases without destroying their own loadouts.
- The resulting team has a credible chance of winning this round.
- The additional expenditure does not create an unacceptable economic disadvantage next round.

**Drop one weapon when:**

- The first drop produces a meaningful improvement.
- The second drop is disproportionately expensive.
- One player can exploit the rifle considerably better.
- Giving two rifles would leave the donors or other teammates in a very poor economic position.

**Don't drop either when:**

- A coordinated eco gives the team a much better subsequent buy.
- The opponent is expected to have a strong full buy.
- The proposed force would leave too many players without armour or useful equipment.
- The money can be preserved for a stronger round.

The crucial point:

**The value of the second drop must be evaluated independently.**

A second drop is not automatically worthwhile simply because another player needs a weapon.

The first drop might improve the team's prospects considerably, while the second might add relatively little but cost enough to break the next buy.

I would calculate:

\[
\Delta V_{drop2} =
V(2\ drops)-V(1\ drop)
\]

Then compare that against the additional economic cost.

This gives you a natural way to decide between a Hero AK and a two-rifle force.

### Who should donate?

Donor selection deserves its own calculation.

I would rank donors by:

1. Ability to afford their intended personal loadout.
2. Whether they already own a saved primary.
3. Money remaining after the donation.
4. Their projected money and inventory after a loss.
5. Whether another teammate can donate at a lower economic cost.

Someone who saved an AK from the previous round is often an excellent donor candidate.

They don't need to purchase their own rifle, so they have more available cash for donations.

A player with $7,000 who needs to buy everything might actually be a worse donor than a player with $5,000 who already has a saved M4.

---

## 6. Force buy versus eco: the decision matrix

This is where I would combine everything.

The following is my proposed initial decision matrix. These are strategic heuristics, not hard-coded CS2 rules.

| Situation | Recommended consideration |
|---|---|
| Everyone can afford a good loadout | Full buy |
| Four players have rifles, one does not | Consider one donation |
| Three rifles, two players need weapons | Compare two-drop force against one hero rifle |
| One excellent player can receive a hero rifle | Consider Hero AK/AWP |
| High loss bonus and good residual money | Force buy becomes more attractive |
| Low loss bonus and poor residual money | Eco becomes more attractive |
| Multiple saved rifles | Spend on armour, utility and missing weapons rather than buying duplicates |
| Opponent is likely saving | Consider cheaper anti-eco weapons and utility |
| Opponent has a strong full buy | Avoid an uncoordinated, under-equipped force |
| Last round before halftime | Prioritize current-round strength |
| Last round of the match | Spend to maximize current win probability |

A few situations deserve additional explanation.

### Maximum loss bonus

At $3,400 loss bonus, losing the next round still generates substantial income.

This means spending some money now can be more sustainable than it would be at a $1,900 loss bonus.

However, don't interpret maximum loss bonus as an unconditional force-buy signal.

Calculate the actual next-round money after purchasing.

For example:

A player has $8,000 and purchases their normal T full buy for $4,800.

They have $3,200 remaining.

If the team loses with a $3,400 loss bonus, that player starts the next round with $6,600 before additional income.

Now consider that player buying an additional AK for $2,700.

They have only $500 remaining, which becomes $3,900 after a maximum loss bonus.

The extra drop has materially damaged their next-round financial position.

That doesn't necessarily mean the drop is wrong: the recipient may retain the rifle, and the current round may be particularly important.

But it is a conscious economic investment rather than a free upgrade.

### Pistol-round aftermath

I would give rounds 2 and 14 special treatment.

These are often the most interesting economy decisions in a match.

The result of the pistol round determines whether the team can play a bonus round, a force buy, a Hero AK or a save.

The bomb-plant reward also matters here.

A T team that plants but loses receives an additional $600 per player, and the planter gets their separate $300 reward. This makes attempting a plant particularly valuable when the team is on a weak buy. [Late Rotate](https://laterotate.com/en/guides/cs2-economy?utm_source=chatgpt.com)

On CT, the additional $50 per T killed makes getting exit kills economically useful even when the round is already lost.

These should be part of the planner's expected-income model.

### Enemy economy

I would absolutely include the opponent's economy.

An identical buy can have different strategic value depending on what the other team can afford.

For example:

- Against a likely eco, a cheaper coordinated buy may be sufficient.
- Against an expected full buy, a single Hero AK can be a high-risk proposition.
- Against a weak opponent buy, SMGs can offer additional kill income.
- Against an opponent with saved AWPs and rifles, a poorly coordinated force can be particularly costly.

The kill reward difference between a typical rifle and an MP9/MAC-10 is $300 per kill. That is a relevant consideration when deciding on bonus-round purchases and anti-eco strategies. [Counter-Strike 2 Wiki](https://counterstrikewiki.com/Kill_Award?utm_source=chatgpt.com)

---

## 7. Full 24-round match considerations

I would explicitly model the match timeline because the value of preserving money changes throughout the match.

| Rounds | Context | Economy considerations |
|---|---|---|
| 1 | First pistol | $800 starting money |
| 2 | Post-pistol | Bonus buy, force, Hero AK or eco |
| 3 | Recovery | Establish first coordinated rifle buy |
| 4–10 | Main economic cycle | Full buys, half buys, drops, saving and force decisions |
| 11 | Penultimate round of half | Consider the approaching economic reset |
| 12 | Last round of half | Maximize current-round spending |
| 13 | Second pistol | New half, $800 starting money |
| 14 | Post-pistol | Repeat pistol aftermath logic |
| 15 | Recovery | Establish second-half economy |
| 16–22 | Main economic cycle | Normal dynamic economy management |
| 23 | Penultimate round of match | Consider the final regulation round |
| 24 | Last regulation round | Maximize current-round spending |

### Halftime

This needs special treatment.

At the side switch, money and equipment are reset. You should not assign economic value to retaining a weapon or money beyond the end of the half.

Consequently, spending during round 12 or 24 should be evaluated almost entirely on its contribution to winning that round.

This is a very important exception to the usual multi-round planning logic.

### Overtime

Overtime should be handled as a separate match segment with its own starting-money configuration.

The starting money is not universally identical across platforms and competitions.

For example:

- FACEIT lists $10,000 as its default overtime starting money, with configurable alternatives.
- BLAST's 2026 tournament handbook specifies $12,500.

Both use six-round overtime blocks. [support.faceit.com](https://support.faceit.com/hc/en-us/articles/17063642043292-Setup-Game-settings-Counter-Strike-2?utm_source=chatgpt.com)

I would therefore make overtime configuration an input rather than hardcoding one universal value.

The same applies to the number of overtime blocks and the rules for repeated overtime.

---

## 8. Tracking saved weapons and equipment

This deserves a dedicated component rather than being an incidental part of the economy calculation.

I would implement an inventory state machine.

For every player, maintain:

```text
PlayerInventory {
    primary_weapon
    secondary_weapon

    armour_value
    has_helmet

    has_defuse_kit

    grenades[]

    last_round_alive

    weapon_origin
    inventory_confidence
}
```

The weapon origin can be:

```text
BOUGHT
SAVED
DONATED
PICKED_UP
UNKNOWN
```

The distinction matters because a teammate who picked up a donated weapon can now retain it into subsequent rounds.

### Inventory transitions

At round end:

**Player survives:** retained equipment carries into the next round.

**Player dies:** their equipment is dropped and may be collected by another player before the round ends.

**Player picks up a weapon:** ownership changes to the new holder.

**Player drops a weapon for a teammate:** ownership changes when the recipient picks it up.

**Halftime:** reset the inventory state.

You should not assume that the player who originally bought a weapon is the player who owns it in the following round.

This is especially important when players exchange AKs, M4s and AWPs.

### Confidence management

I would introduce three confidence states:

| State | Meaning |
|---|---|
| Confirmed | Directly observed |
| Inferred | Derived from previous state and known events |
| Unknown | Insufficient evidence |

For example, if you know a player survived the previous round with an AK, the AK can be confidently carried forward.

If the player died and you did not observe whether someone retrieved the dropped AK, you should not assume it still exists in the team's inventory.

You can also use equipment value from the scoreboard, where available, to cross-check your reconstruction. It is useful for detecting inconsistencies, although it does not identify every weapon.

The important design principle is to avoid silently turning uncertain inventory into confirmed equipment.

---

## 9. How I would implement the actual planner

I would use a candidate-plan evaluation approach.

Rather than asking the system to independently recommend purchases for five players, generate several coherent team configurations.

For each configuration, evaluate:

```text
BuyPlan {
    buy_type

    player_loadouts[]

    weapon_donations[]

    total_team_spend

    current_team_strength

    projected_loss_economy

    projected_win_economy

    next_round_readiness

    expected_weapon_retention

    scoreline_importance
}
```

Possible `buy_type` values:

```text
FULL_BUY
HALF_BUY
FORCE_BUY
ECO
HERO_RIFLE
```

The planner would generate and compare configurations, rather than always selecting the most expensive loadout.

### Scoring the configurations

Conceptually:

\[
Score(plan) =
P(Win|plan)\cdot V_{round}
+
E(V_{future\ economy}|plan)
\]

Where:

- \(P(Win|plan)\) is the estimated probability of winning the current round.
- \(V_{round}\) is the importance of winning this round.
- \(E(V_{future\ economy}|plan)\) is the expected value of the resulting economic state.

The win probability should consider:

- Your team's weapon distribution.
- Opponent equipment.
- Armour and utility.
- Player-specific weapon performance.
- Map and side.
- Whether the team has an AWP.
- Whether the team is playing a hero-gun strategy.

The future economy value should consider:

- Money remaining after purchases.
- Loss bonus.
- Expected kill rewards.
- Bomb-plant probability.
- Saved weapons.
- Expected equipment retention.
- Next-round full-buy readiness.

This is essentially a small economic optimisation problem with a short planning horizon.

I would initially use a two-round lookahead, with a third round considered when the economy is particularly constrained.

You don't need a sophisticated Monte Carlo implementation immediately. A deterministic evaluation of several plausible win/loss scenarios is a perfectly reasonable first version.

### What the recommendation should look like

I would avoid outputting something generic like:

> You should force buy.

Instead, provide an explanation:

**Recommended: Force buy with one donation**

- Player A already has a saved AK.
- Player B can afford armour and utility but not a premium rifle.
- Player C has enough surplus cash to donate another AK.
- Player D should preserve their cash.
- A second donation would significantly reduce Player C's next-round buying power.
- The one-drop configuration provides a better balance between immediate round strength and next-round readiness.

This is considerably more useful than showing five independent purchase recommendations.

---

## 10. Calibration from actual matches

This is where I would avoid prematurely assigning arbitrary weights to player performance, survival probability or economic preservation.

You can extract a lot of useful information from actual demos.

For every round, collect:

| Feature | Purpose |
|---|---|
| Starting money per player | Reconstruct economy |
| Starting equipment | Determine actual buy |
| Weapons saved | Calculate retained economic value |
| Weapon purchases | Identify buy decisions |
| Donations | Identify team redistribution |
| Player kills | Calculate income |
| Bomb plants | Calculate T economic rewards |
| T eliminations | Calculate CT shared rewards |
| Equipment at round end | Determine retained assets |
| Round outcome | Measure immediate result |
| Following-round equipment | Measure economic consequences |

I'd start by measuring the following:

**A. Hero-gun effectiveness**

How frequently does a team with one premium rifle and otherwise weak equipment win the round?

How much does the answer differ depending on whether the weapon is held by a high-impact player or an average player?

**B. Number of donated weapons**

Compare teams with:

- Zero additional rifles.
- One hero rifle.
- Two additional rifles.
- Several coordinated rifles.

Separate the results by opponent buy and map side.

**C. Donor effectiveness**

Did donating a weapon actually increase the team's round-winning probability enough to justify the financial cost?

Did the donor become economically disadvantaged in subsequent rounds?

**D. Retained equipment**

How frequently do players survive with expensive equipment?

Which player roles tend to retain weapons?

Does giving a rifle to a particular player result in better weapon retention?

**E. Economy recovery**

How often does an eco produce a successful full buy next round?

How often does a force buy leave the team economically disadvantaged for multiple rounds?

These are much more useful calibration targets than simply comparing the win rate of rounds labelled eco, force or full buy.

Your parsed demo corpus can provide the offline ground truth for inventory transitions, purchases, kills, survival and subsequent-round equipment. That is particularly valuable because you can validate the live GSI/OCR state reconstruction against the actual recorded match. 

---

## 11. My recommendation for the first implementation

I would build this in four stages.

**Stage 1: Economy reconstruction**

Get these working reliably:

- All five players' cash from OCR.
- Current round, side and score.
- Current loss bonus.
- Individual inventory reconstruction.
- Saved weapons and equipment.
- Exact team and individual economic rewards.

Do not start optimising buys until this is reliable.

**Stage 2: Deterministic buy planner**

Implement the candidate configurations:

- Full buy.
- Half buy.
- Force buy.
- Eco.
- One-drop hero rifle.
- Two-drop force buy.

Calculate the cost and projected next-round state for each.

This stage should already produce useful recommendations without machine learning.

**Stage 3: Player-specific optimisation**

Introduce historical performance, weapon preference, role, survival tendencies and weapon-specific impact.

Use these to select recipients and donors.

Do not use current-match K/D as the primary performance metric.

**Stage 4: Empirical calibration**

Use actual match outcomes to adjust the estimated value of different configurations.

Eventually, you could build a model estimating:

\[
P(\text{round win} \mid
\text{team loadouts},
\text{opponent loadouts},
\text{player attributes},
\text{match state})
\]

Then the buy planner can compare its candidate configurations using estimated round-winning probabilities and future economy.

---

## Final take: the three decisions I would prioritize

There are three separate optimisations here, and I would keep them distinct in the implementation.

**1. Should the team buy at all?**

This is the force-versus-eco decision. It should depend on current equipment, money, loss bonus, opponent economy, future buy readiness and match situation.

**2. How many weapons should be donated?**

This is a resource-allocation decision. Compare zero, one and two donations, including the financial consequences for the donors.

**3. Who should receive the weapons?**

This is a player-selection decision. Use existing inventory, ability to afford complementary equipment, role, weapon-specific performance and survival probability.

The biggest mistake would be combining these into a single rule such as "always drop to the best player" or "always make sure everyone has a rifle".

Sometimes a single Hero AK is the right decision. Sometimes two donations create a much stronger force. Sometimes retaining the money for a coordinated full buy is substantially better.

The system should be able to explain why it selected each configuration, including why it rejected the alternatives.

**One particularly important design choice:** make the recommendation engine evaluate the entire team's resulting economic state, not just the recipient's improved loadout. That's what will make the difference between an ordinary buy calculator and a proper CS2 economy planner.
