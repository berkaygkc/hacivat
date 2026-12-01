# M5 "Language intelligence": questions for the PO

Date: 2026-11-17 (v2). These questions go with `plan-m5.md` v2 in the same folder. None of them blocks the work. Each one has a **recommended default**. The builders follow that default and log it until you answer. Questions 1–5 matter most, because they change what users see every day or how strict the safety check is.

**What changed since the first version of this list:**
- Your keyboard input (VS Code habits, ⇧⌥F for reformat, ⌥⌘[ / ⌥⌘] for folding, everything remappable) is now applied. Question 1 is rewritten around what is still open.
- Question 1's old claim that CI already checks every new shortcut on Turkish, German, French and Polish layouts was not true for Mac. M5 now adds that check for Mac too.
- Question 5 now says that the specification contradicts itself on this point.
- Questions 4, 11 and 12 are updated. Questions 14 and 15 are new.

A few words used below:
- **Completion**: the list of suggestions that pops up while you type SQL (table names, columns, keywords).
- **Parser**: the part of Hacivat that reads SQL and works out its structure ("this is a SELECT, this is its FROM list"). M5 writes our own parser. Until now Hacivat used two borrowed ones: PostgreSQL's real parser (libpg_query) and a general-purpose Rust library (sqlparser-rs).
- **Classifier**: the safety check that decides whether a statement only reads or can change data. It decides what read-only connections may run, and when a production connection asks "are you sure?".
- **Keymap / preset**: the list of keyboard shortcuts. The default one follows VS Code. The optional "DataGrip" preset follows DataGrip. You can change any shortcut.

---

## Top 5

### 1. Keyboard shortcuts: what is still open after your VS Code input

**Already applied (from your input):** reformat SQL is **⇧⌥F** on Mac and **Shift+Alt+F** on Windows/Linux. Linux also keeps **Ctrl+Shift+I** for reformat, as in VS Code. Folding stays ⌥⌘[ / ⌥⌘]. Every shortcut can be changed. The DataGrip preset keeps DataGrip's keys (⌥⌘L to reformat, F2 for the next problem).

**One cost you should know about.** On a Mac, holding Option types special characters. ⇧⌥F types "Ï" on a US keyboard. While ⇧⌥F means "reformat", that character can't be typed with the keyboard in the editor; it is still available from Edit > Emoji & Symbols. Before anything ships, Hacivat records what ⇧⌥F types on six Mac layouts (US, Turkish Q, Turkish F, German, French, Polish), and you see that table. If a layout needs that character (a letter of its language, or a normal symbol), the shortcut steps aside **on that layout only**: the character types normally, and ⌥⌘L reformats instead.
**Recommended default:** keep ⇧⌥F with that safeguard.

**Still open: the other new shortcuts.** Recommended defaults, chosen to match VS Code wherever that is possible:

| Action | Mac | Windows / Linux | Note |
|---|---|---|---|
| Open completion | Ctrl+Space **and** ⌘I | Ctrl+Space **and** Ctrl+I | On most Macs, Ctrl+Space switches the keyboard language, and Chinese/Japanese/Korean input methods take it on every system. So there is always a second key. VS Code uses the same second key. |
| Next / previous problem | F8 / Shift+F8 | F8 / Shift+F8 | Same as VS Code. In VS Code, F2 is "rename". |
| Show info about the name under the cursor (the hover card, by keyboard) | Ctrl+J | Shift+F1 | VS Code's key (⌘K ⌘I) can't be used, because ⌘K / Ctrl+K opens Hacivat's command palette. Ctrl+Shift+I is not used for this, because on Linux it means "reformat" in VS Code. |
| Turn soft wrap on/off | ⌥⌘Z | Alt+Z | VS Code uses ⌥Z on Mac, but on a Polish Mac keyboard ⌥Z types the letter "ż". |
| Replace | ⌥⌘F | Ctrl+H | Same as VS Code. |
| Problems list | ⇧⌘M | Ctrl+Shift+M | Same as VS Code. |

**Why.** You asked for VS Code habits. Each exception above has a concrete reason: a key that Hacivat already uses, or a key that would steal a letter on a supported keyboard layout.

### 2. How should "Reformat SQL" lay out a query by default?

**Question.** The formatter rewrites spacing and line breaks, never meaning. A default style has to be picked. The register (D-060) asked for user research, but none has been done.

**Recommended default:** a preset called **Default**:
- keywords in CAPITALS (`SELECT`, `FROM`); your table and column names are never changed;
- 4-space indent; lines up to 100 characters;
- commas at the end of a line;
- `AND`/`OR` at the start of a line;
- one blank line between statements;
- multi-row `INSERT … VALUES` lined up in columns (up to 1,000 rows).

Two more presets: **Compact** (short, close to DBeaver's style) and **Aligned** (aliases and column definitions lined up). **Format on save stays off.**

Example of the Default preset:
```sql
SELECT c.full_name,
       count(*) AS orders
FROM customers c
    JOIN orders o ON o.customer_id = c.id
WHERE c.city = 'İzmir'
    AND o.created_at > now() - INTERVAL '30 days'
GROUP BY c.full_name;
```
**Why.** These are the most common choices in SQL style guides and tools. Changing the default later would reformat everyone's files differently, so it is worth one look from you now. (The gate also checks that the formatter really formats at least 95 % of the PostgreSQL test statements it understands, instead of quietly skipping them.)

### 3. What counts toward the "98 % agreement with PostgreSQL" goal?

**Question.** The spec requires our PostgreSQL parser to agree with PostgreSQL's own parser on at least 98 % of statements. We test this on PostgreSQL's own test suite: thousands of statements, many of them unusual. Our parser does not try to understand every rare admin command, such as `CREATE SUBSCRIPTION` or `ALTER SYSTEM`. It marks those "not understood", which is safe: the classifier still uses PostgreSQL's own parser for safety. Should those rare commands count against the 98 %?

**Recommended default.** Count only the statement types we claim to support: queries, INSERT/UPDATE/DELETE/MERGE, the common CREATE/ALTER/DROP, transactions, SET/SHOW, EXPLAIN, COPY, GRANT and a few more (the full list is in plan rule R-M5-10). **The list is frozen once it is reviewed**, so it can't quietly shrink to make the number look better. **Always show the other numbers too**: how many statements the supported list covers, and agreement over *all* statements. The gate report shows all of them.

**Why.** The goal is to prove that what we parse, we parse correctly. Counting statements we deliberately leave alone would hide real errors behind noise, or push us to spend weeks on rare commands that completion and formatting never need. Showing all the numbers keeps it honest.

### 4. Should MySQL, MariaDB and SQLite meet the same 98 % bar?

**Question.** The spec gives the 98 % goal only for PostgreSQL. After M5, our own parser becomes the main safety reader for MySQL, MariaDB and SQLite, with sqlparser-rs as a second opinion. If our parser does not understand a harmless query, a **read-only** connection refuses it. That is safe, but annoying.

**Recommended default.** Yes, the same bar, measured against the real servers:
- **MySQL and MariaDB** check each statement with their own "prepare" step, which reads a statement without running it. Some statement types can't be prepared at all. Those are counted separately and listed for each server version, so you see how much the test really covers.
- **SQLite** has its own "prepare" step too, but its error code is the same for "bad syntax" and "unknown table". A short experiment at the start of M5 looks for a reliable way to tell the two apart. If there is none, SQLite is checked against sqlparser-rs plus a hand-checked list instead, and the gate report says exactly that.

It is a gate criterion. Read-only connections must also keep refusing **zero** of our 300+ test read queries per database.

**Why.** It is the only way to know the new parser won't make read-only MySQL users' lives worse than M3's interim solution. It costs some extra grammar work in the plan's first half.

### 5. When two parsers disagree on a PostgreSQL statement, should Hacivat refuse it?

**Question.** For PostgreSQL, PostgreSQL's own parser stays the authority on safety. M5 adds our parser as a second check. Suppose the two disagree about what kind of statement it is: one says "SELECT", the other says "DELETE". Should Hacivat refuse to run it? And what if our parser simply doesn't understand the statement?

**You should know:** the design documents contradict each other here. The safety chapter says "refuse if *any* parser fails". The parser chapter says "refuse only if PostgreSQL's parser fails, or the two disagree". The recommendation follows the parser chapter, and the decision is written down with both quotes.

**Recommended default.**
- **Refuse** when both understand it and disagree on the kind. That is a real warning sign. This refusal applies to **every** connection type, admin included. So before the switch, the two parsers must agree on the kind of **every** statement of PostgreSQL's test suite that both understand.
- **Don't refuse** when only our parser fails to understand it. PostgreSQL's own parser already understood it. The report records "our parser had a gap" so we can fix it.

**Why.** A disagreement between two parsers is exactly the kind of crack attackers use, so it is refused. But refusing every statement our young parser hasn't learned yet would block honest work on read-only and production PostgreSQL connections, with no safety gain.

---

## Other questions

### 6. Show a one-click "Apply fix" button in v1?

Some lint warnings come with a safe automatic fix. For example `WHERE city = NULL`, which never matches anything, can be fixed to `WHERE city IS NULL`. The editor design notes put "quick fixes" in v1.x. The lint engine in v1 already computes these fixes and double-checks that they don't change meaning.
**Recommended default:** yes. Show **Apply fix** in the hover card and the problems list, for safe fixes only. "Fix everything" and the Alt+Enter menu stay v1.x. A fix is never applied before its double-check has finished.
**Why:** it is a small addition on top of work that is already done, and it makes the warnings useful instead of just red.

### 7. Turkish table names and JOIN suggestions

When you type `JOIN`, Hacivat suggests the whole join (`customers c ON o.customer_id = c.id`). It uses real foreign keys first. When there are none, it guesses from names (`customer_id` → table `customers`). That guess only knows **English** plurals. Turkish schemas (`musteri_id` → `musteriler`) need a rule.
**Recommended default:** English guessing on. For Turkish, a ready-made rule **template** (`-ler/-lar`) is offered in the connection's settings file (`profiles/<connection>.toml`, section `[completion]`), but it is not switched on automatically. There is no visual rule editor in v1.
**Why:** a guessing rule switched on silently can suggest wrong joins. Real foreign keys always work in any language.

### 8. Selecting part of a function body and running it

M3 refused to run a selection that sits inside a function body (`$$ … $$`), and moved the question to M5. The spec puts "understanding the inside of function bodies" in v1.x.
**Recommended default:** keep refusing in v1 (the spec wins). Running a selection works everywhere else.
**Why:** running code cut out of a function body without understanding it could run something different from what you see.

### 9. Keep sqlparser-rs (it makes the app 6.5 MB bigger)?

M3's gate noted that sqlparser-rs adds about 6.5 MB to the download, and asked whether M5 should remove it. The spec requires a second opinion for MySQL/MariaDB/SQLite safety.
**Recommended default:** keep it as the second opinion, and try to trim the parts of it we don't use. The size is reported at the M5 gate.
**Why:** two independent readers that must agree are harder to fool than one. The safety gain is worth 6.5 MB.

### 10. Safety check speed

The spec's target is that the safety check takes at most 1 ms per 10 KB of SQL. M3 measured 1.5–3 ms and you accepted 2 ms for now. M5's extra cross-check may add a little. M5 also measures the check while a large PostgreSQL file is being reformatted, because both use PostgreSQL's parser; the safety check always goes first.
**Recommended default:** measure in M5. If 1 ms is still missed, keep the 2 ms limit for v1.
**Why:** the check never runs on the screen's thread, so typing never waits on it. A 10 KB statement is rare.

### 11. Learn from the suggestions you pick?

Hacivat can rank the suggestions you choose often higher, per connection.
**Recommended default:** on, stored **only on your machine** (names only, never data), fading after about two weeks, with a "Clear" button in Settings. **Nothing is recorded when query history is turned off or the console is private.**
**Why:** it noticeably improves the first suggestion. Nothing is sent anywhere.

### 12. Where does the list of problems live?

Errors and warnings appear as squiggles in the editor. A list of all of them helps in long scripts.
**Recommended default:** a **Problems** tab next to the Output log at the bottom of the console, with a count. F8 and Shift+F8 jump between problems even when the tab is closed (F2 / Shift+F2 in the DataGrip preset).
**Why:** it sits where people already look for messages, and it adds no new panel.

### 13. Add a short name automatically when you pick a table?

When you pick `customers` after `FROM`, Hacivat can write `customers c`, so the columns you pick later become `c.full_name`.
**Recommended default:** on, without the word `AS`. A Settings switch turns it off.
**Why:** short aliases keep queries readable, and later suggestions use them. Some people dislike it, hence the switch.

### 14. NEW: some DataGrip behaviours are left out of the completion tests on purpose

The behaviour tests come from a list of DataGrip cases. Some of those cases need features the spec puts after v1: parameter hints, "smart" type-matching suggestions, templates, JSON key suggestions, postfix shortcuts such as `.join`, and the little "1:n" labels on joins. Those cases are marked "not in v1" with the reason, instead of being quietly dropped. The counts:
- completion: **42 of 50** cases must pass (5 left out for later, 3 are for SQL Server/Oracle);
- JOIN suggestions: **10 of 17**;
- aliases: **7 of 8**;
- qualification: **5 or 6 of 6** (the sixth needs dragging a table from the explorer, if M4 offers that).

**Recommended default:** accept these counts for v1. Each left-out case can be promoted later with one decision.
**Why:** you see the gap now, not first at the gate.

### 15. NEW: running one part of a `WITH` query

With the caret inside a subquery, "Run" can offer to run just that subquery. A `WITH` query has named parts. If the part under the caret uses another named part, the correct thing to send would be a new text stitched together from both, which is not what you see on screen.
**Recommended default:** in that case, run the whole statement. Only offer a single named part when it stands on its own. Stitching parts together waits for v1.x.
**Why:** what Run sends must always be exactly what the preview highlights. A stitched text would break that promise for a rare case.

---

## For information (already decided; no answer needed)

- **Name resolution mode:** consoles treat each statement on its own ("Playground"). Script files see the tables created earlier in the same file ("Script"). The mode is shown in the status bar and can be switched with one click (D-055).
- **Completion after `FROM ` / `JOIN `** opens by itself; soft wrap is off by default (D-071).
- **JOIN conditions** are written as `existing_table.col = new_table.col`, with aliases numbered `c2`, `c3` (D-056).
- **"Unknown table" warnings only appear when Hacivat is sure.** If part of the database hasn't been loaded yet, it stays quiet instead of guessing.
- **Missing semicolons.** When you forget a `;` and a blank line separates two statements, the editor now checks with the parser whether it really is two statements, and shows a small hint. This only affects the editor's view. What "Run" sends is never decided this way.
- **The safety switch can't quietly become weaker.** Every test statement is checked old against new: its class, its effects, its warnings and the decision for every kind of connection. A statement that becomes less strict is allowed only with written proof and a second reviewer's approval, and you get the list at the gate.
- **Turkish:** every new message ships in English and Turkish together, for your review. That includes the long help texts of the 20 lint rules. The open "deyim" vs "ifade" choice for "statement" from M3 is still yours.

## PO input already given (2026-11-17, M3 decision list, M3c-09)

- Q1 (shortcuts): the PO uses VS Code habits and wants them as remappable defaults. Reformat on macOS = ⇧⌥F (not ⌥⌘L); Windows/Linux Shift+Alt+F. Folding defaults ⌥⌘[ / ⌥⌘] (set in M3c by m3c-po-fixes).
  - **How v2 applies it:** plan rule R-M5-18 and Task 1b. ⇧⌥F is the single listed exception to the Mac "no bare Option key" rule, with the per-layout table and the step-aside rule described in question 1. F8/Shift+F8, Ctrl+I and Linux Ctrl+Shift+I follow VS Code. The folding keys are checked on the Turkish, German, French and Polish layouts like every other default key.
