# HaCARs: Story Bible

The reference for everyone who writes mission text: who the characters are, what happened, and when the player finds out. Mission objectives, hints and answers don't change for the story. All of it is written and in the game (`crates/hacars_world/missions/`).

**This document spoils everything.**

---

## 1. The story in short

You start at **the Range**, a small vehicle security lab. While you learn to read and forge CAN traffic, somebody starts doing the same to the cars of a ride-share company. The trail leads through the cars' remote service connection to a whole fleet, and then back to the lab: the attacker, **Hilda Achterberg**, had your job before you. She reported this flaw. The lab closed her report to keep a customer happy, and now she is proving she was right.

She *was* right. What she's doing about it is still wrong, and people get hurt. The final act is about fixing the flaw properly.

**The question behind it all:** you know something dangerous and nobody listens. What do you do?

## 2. Tone

- Calm, dry and practical. These are people who like their work, with a problem to solve.
- The car is the star. Story text explains *why* you're on this bus today, then gets out of the way.
- Nobody is a genius hacker. Every attack in the story is one the player has done.
- No villains' speeches. Hilda is tired and precise, and she's sure she's right. Anton and John have understandable reasons for being wrong.
- It's fine for people to be funny. It's not fine to joke about the crash risk.

## 3. Cast

| Who | Role | Voice |
|---|---|---|
| **You** | The new analyst. Never named, never given a gender or lines of dialogue. | – |
| **John Solberg** (he) | Runs the Range. Your mentor. | Short sentences, dry humour. Asks questions instead of giving answers. Goes quiet when the past comes up. |
| **Anton Reyes** (he) | Operations manager at **Tramline**, a ride-share company with a fleet of Kestrels. The client. | Busy and skeptical. Talks in costs and cars off the road. Honest once he's convinced. |
| **Sergeant Jennifer Brandt** (she) | City police, vehicle crime. | Polite and exact. Not technical, and says so. Asks the question everyone else avoided. |
| **Hilda Achterberg** (she) | Your predecessor. Unknown until the end of Act 4; until then "the other tester". | Writes like a lab report: numbered points, no threats, no exclamation marks. |

**John's secret** is the emotional centre: he signed the paper that closed Hilda's report. He suspects Hilda from the end of Act 3 and doesn't tell you until Act 4 is over.

**Organisations:** *The Range* (the lab), *Tramline* (the fleet), *Kestrel* (the car maker, only ever heard through statements and letters). The makes other than Kestrel are generated per player, so the story must never name one.

## 4. What really happened

| When | What |
|---|---|
| 2 years ago | Tramline has Kestrel fit remote service to its fleet, so a workshop can reach a car through its radio. The Range is hired to check it. |
| 20 months ago | Hilda finds that the body module's key is the seed XOR a constant, and that the constant is the same in **every** Kestrel. Anyone who hears one visit can unlock them all. |
| 19 months ago | Kestrel answers that the risk is "theoretical". It's also one of the Range's biggest customers. John marks the report *closed, accepted risk*. Hilda objects, in writing, and is told to move on. |
| 18 months ago | Hilda resigns. |
| Last year | She writes to Kestrel twice more. There's no answer. She publishes nothing, but she builds a tool. |
| 3 weeks ago | You're hired. You get her desk. |
| Act 2 | She makes a Tramline Sparrow flash its hazards and show 200 km/h, through a box fitted to its bus. She picked an empty car on a quiet street. A passenger had just got in. |
| Acts 3–4 | She keeps visiting Tramline's Merlins over remote service, and reads but doesn't write. She has boxes in five more cars. |
| Act 4 | Somebody she showed the tool to has sold a copy. It's used to steal a Merlin for a robbery. She didn't plan that, and it's her doing. |

## 5. Hilda's fingerprint

A clue the player can find on the bus, before any character mentions it.

Diagnostic frames are padded to 8 bytes, and every tool picks its own filler. Today in the game, the ECUs pad with `AA` and the workshop's tester with `00`. **Hilda's tool pads with `5A`.**

- **Planted** in *Shared secret*: some of the "workshop's" visits are padded with `5A`. No text points it out. A careful player sees two testers where the briefing promised one.
- **Confirmed** in the debrief of that mission. John: "A tool always fills with the same byte. That's not one workshop."
- **Paid off** after *Mixed fleet*: an old capture from the Range's own archive, made by your predecessor, is padded with `5A`.

`sim/workshop.rs` does this: the second visit, and every third after it, uses the other padding. Seeds, keys, timing and the mission's answers are the same for both. John's line in *The getaway* ties the stolen car to the same tool.

## 6. Who knows what, and when

| From | The player knows |
|---|---|
| Act 1 | This desk used to be someone else's. The Codex was written by them. |
| End of Act 2 | Somebody outside the lab can do what you just learned. |
| *Two of a kind* | John knows of another secret that is the same everywhere. |
| *Shared secret* | There are two testers. One isn't the workshop. |
| End of Act 3 | The other tester writes to the lab, unsigned, and knows how the lab works. |
| *Odometer hunt* | They're telling the truth, at least about this. |
| *The getaway* | Their tool is loose, and people are getting hurt. |
| End of Act 4 | It's Hilda, she was right, and John closed the report. |
| Act 5 | How it's fixed, and what it costs everyone. |

**The twist about the Codex:** the player has been learning from Hilda all along. Her name is never hidden by a lie: John only ever says "your predecessor wrote it".

## 7. Mission by mission

"Now" is what the mission already is. "Story" is the reason for it.

### Act 0: Primer
Skippable, so nothing important happens here. First day. John: if you know this, skip it; nobody's watching.

### Act 1: Listen
The red Sparrow is the Range's training car. Light and friendly, one line per mission, no plot beyond the desk and the Codex.

| Mission | Story |
|---|---|
| First tap | Day one in the car. John: do one thing, see what moves. Afterwards: the Codex is "your predecessor's work. Solid notes. Use them." |
| Lights on | One switch, one bit. Write it down. |
| Start bits | Paperwork before the first drive: the right bytes, started at the wrong end, give a wrong speed. |
| Speedometer | First drive. The radar gun is the only thing here that can't be lied to. |
| Locked up | Make the radar and the car disagree without sending a thing: stand on the brake, and the car believes it's standing still. "Remember that the next time someone shows you a log." |
| Revs | John warns about lookalikes: cause and effect. |
| Which way? | Short. John isn't in; he left a note. |
| Gear selector | Afterwards you ask about your predecessor. John changes the subject to the bits you found. |
| Odometer | Anton's first appearance: Tramline wants a fleet checked, "a formality". |

### Act 2: Speak
It's fun until the last mission.

| Mission | Story |
|---|---|
| Blink | You're allowed to send. House rule: our cars, our permission, nobody in the road. |
| All at once | More fun. |
| Honk | An old van from an auction, and nobody wrote down where its horn is. A light moment before the dials start to lie. The text doesn't say what the horn plays: that's for the player to hear. |
| Gauge lies | John: who else believes that number? (The door locks do.) |
| Rescue mode | Kestrel's statement: after a crash, every Kestrel unlocks its doors and switches on its hazards. John: find out who tells the doors. One forged crash opens a moving car. "Kestrel will want to call it theoretical", which is what it did to Hilda's report. |
| Signed & sealed | Same lesson, other lock. "A checksum stops noise. It doesn't stop people." |
| Hazards at speed | **The incident.** Yesterday a Tramline Sparrow flashed its hazards and showed 200 km/h on a quiet street, moments after a passenger got in. Anton says it's a faulty cluster. Show him it can be done on purpose. |

Debrief: you reproduced it exactly. The lab has the only cars set up for this, and all of them were in the garage.

### Interlude: Locked Out
Between Acts 2 and 3, and not counted as an act (`interlude: true`). Somebody was in the garage, so John has the lab's own Sparrow fitted with ignition lockouts and has you test each. Light again, after the incident. John buys, you open, and each lock fails for a better reason than the one before.

| Mission | Story |
|---|---|
| Loops | Your predecessor hardly used the Transmit window: she wrote programs. (John doesn't say "she".) Learn that. |
| Three digits | "The shop says it's unbeatable." Five seconds. |
| Question and answer | A better box, and by mistake its installer's manual. |
| Two of a kind | No manual. But two boxes have the same secret. John: "I've heard that somewhere before", which is Hilda's report. He doesn't say where. |
| Sixteen bits | An honest shop that publishes its rule. Only the secret is too short. |
| Borrowed key | Real cryptography, and the key on the bench. You don't break it, you ask it. |

Nobody defeats a lock on a car that isn't the lab's.

### Act 3: Through the Gateway
Anton's answer is to move passengers to the newer Merlins. "Three networks and a gateway. Problem solved."

| Mission | Story |
|---|---|
| Segmented | Check his claim. At first he's right: no flood gets through from the radio. |
| Ask nicely | Except for the one door that workshops need. |
| Shared secret | Tramline's remote workshop is at work. The rule for the key is trivial, and there's the **second tester**. |
| Quiet please | Kestrel sends a Merlin with intrusion detection and a statement that this settles it. You show that it doesn't. |

Debrief: that evening the lab gets an unsigned message: *"1. The detector counts. 2. You found the way round it faster than I did. 3. Ask why the constant was never changed."* John reads it twice and says nothing.

### Act 4: The Fleet

| Mission | Story |
|---|---|
| Who's who | Tramline's mechanics found five boxes that nobody ordered, wired into five Merlins. They're still running, and Brandt has had their feeds passed to the lab. The blue sedan has a booking in an hour. Which feed is it? |
| Odometer hunt | A second message: *"1. One of these eight is past 150,000 km. 2. Their records say none is. 3. Check."* Anton is sure his records are right. They aren't, and he pulls the car off the road himself. He takes the lab seriously from here on. |
| The getaway | A Tramline Merlin was stolen with a copy of the tool and used in a robbery. The other three black sedans are ordinary Tramline drivers going home. Brandt needs it marked, not stopped. The lab has fitted its own taps to the whole fleet by now, so you do to this car what Hilda did to the Sparrow, this time with permission. |
| Mixed fleet | Anton's done with Kestrel and has bought another make. You show him it's the same problem in another language. |

Debrief: Brandt asks for everything the lab has on remote service. In the archive is a capture from 20 months ago, padded with `5A`, next to a report by Hilda Achterberg, author of the Codex. It describes everything you found in Act 3. Across the top: *closed, accepted risk*, signed J. Solberg. John: "I should have told you on your first day."

**This is the end of what M5 ships**, so it has to work as a cliffhanger.

### Act 5: Modern Architecture
- Kestrel's next generation, the **Lanner**, wants proof of who sent each message. The Range gets to test it before it ships, this time with Hilda's report on the table.
- Hilda makes contact openly. She has one more demonstration planned, on the day the new cars are announced. You need to show her that it isn't needed any more.
- The switch of sides from the plan: you configure the defences, and the attacks they have to stop are your own from Acts 2 to 4.
- **Ending:** the report is reopened and published, with a fix and a date. Hilda's name is on it. She also answers for the Sparrow and the stolen car; one doesn't cancel the other. John resigns.

## 8. What the story teaches

Responsible disclosure, through events instead of a lecture:

1. Report it to the people who can fix it, in writing, with a deadline.
2. If they don't answer, there are others to go to: a coordinator, a regulator, the operators of the cars. Hilda had options left. John should have offered them.
3. "Theoretical" is not an answer to a working demonstration.
4. Testing on cars you don't own, with people in them, is never a demonstration.
5. Once a tool leaves your hands, you don't decide what it's used for.

A short real-world note (permission, law, where to report) is in the Codex as *When you find a flaw*, unlocked at the end of Act 4. John wrote that page; the rest are Hilda's.

## 9. Writing rules

**Format.** Each mission has an optional `intro` and `outro`, lists of lines such as `(speaker: John, text: "...")`. They're shown above the briefing and below the debrief, visibly separate from them. The speakers are the `Speaker` enum in `mission/data.rs`: `John`, `Anton`, `Brandt`, `Kestrel`, `Unsigned` (the messages from the other tester) and `Narrator` (no name shown). Hilda gets her own when she makes contact in Act 5. Everybody is shown with a picture (`ui/faces.rs`): `Unsigned` has a hooded figure, so that nothing says who it is, `Kestrel` its emblem, and `Narrator` somebody at a microphone.

- **Length:** at most 60 words for an intro and 40 for an outro. The incident, *The getaway* and the ends of Acts 4 and 5 may use double.
- **Praise:** every act has `praise`, shown in a window of its own after its last debrief, at most 60 words. John always says something. He's sparing with compliments, so they're specific: what the player did, and why that's hard. It comes right after the act's last outro and mustn't trample it. After Act 3 it's the next morning, and after Act 4 he knows he has no right to be forgiven.
- **Skippable:** a player who ignores every story line can still finish every mission. Facts needed to solve one stay in the briefing.
- **Technical text stays put.** Briefings change only where they contradict the story: the opening lines of *Who's who*, *Odometer hunt* and *The getaway*, and who owns the Merlin in Act 3.
- **No spoilers for the puzzle.** Story lines follow the same rule as wrong-answer feedback: never the answer, or the car, or the tap.
- **True to the simulation.** If a character says the car did something, the car has to be able to do it. From behind a Merlin's radio, no flood works; that's why the Act 2 incident happens in a one-bus Sparrow.
- **True for every seed.** The city and the other makes are generated. Safe to name: Market Ave, Water St, the Harbor Expressway, Kestrel, Sparrow, Merlin.
- **No gender or name for the player.** Others say "you".
- **Fonts:** no "→" in UI text.
- Each intro has to make sense to someone who skipped Act 0 or last played a month ago.

**Checked:** an unknown speaker doesn't load, and tests cover the length limits, empty lines and "→".

## 10. How it ends

Decided and built 2026-12-12.

1. **John resigns.** The lab's new disclosure policy is his last act there: nobody closes a report alone. It gives closing Hilda's report a cost, and nobody makes him do it. He says so in the outro of *Signed off*.
2. **The player decides whether to tell Brandt that Hilda has made contact.**
   - **When:** after *Proof of sender*, when Hilda first writes under her own name, before the next mission starts.
   - **What it changes:** later lines only: in the outros of *Signed, sealed* and *Signed off*, and in the ending. Never a puzzle, a hint or which missions open.
   - **Neither answer is the right one.** Telling is honest with the police and may cost Hilda's trust. Waiting gives her the chance to come forward herself, and Brandt will ask why you waited. No character tells the player they chose wrong.
   - **The ending is the same:** the report is published with Hilda's name on it, and she answers for the Sparrow and the stolen car. What differs is whether Brandt heard it from you or from her.
   - Someone who hasn't chosen, such as a player with an older save, gets lines that fit both.

3. **The ending screen** says what became of everybody: the Lanner ships late and fixed, the older Kestrels get a date and a key of their own each, Hilda answers for what she did and the court reads her report, and the Codex gets its author's name. Its last line leads to the sandbox.
4. **The Story window** keeps every line from finished missions, so the unsigned messages can be read again.

**Writing lines that depend on the choice:** give a line `when: Chose("told-brandt")` or `when: Chose("waited")`, always both, and `when: Undecided("hilda")` if it would leave a gap for someone who hasn't chosen.
