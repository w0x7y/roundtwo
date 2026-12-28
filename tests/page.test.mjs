// Runs the first script of src/page.html, which holds the page's data logic and draws nothing.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const page = readFileSync(new URL("../src/page.html", import.meta.url), "utf8");
const source = page.match(/<script>\n([\s\S]*?)<\/script>/)[1];
const { itemsOf, matchAnswers, packAnswers, statusOfEntry, buildMarkdown, saidLines, clock, splitLines, compareText, compareWords, oneColumn, foldRows } =
  new Function(`${source}; return { itemsOf, matchAnswers, packAnswers, statusOfEntry, buildMarkdown, saidLines, clock, splitLines, compareText, compareWords, oneColumn, foldRows };`)();

const file = (path, hash = path, label = null) => ({ path, hash, label });
const item = (id, shape, files, kind = "image") => ({ id, title: id, kind, shape, files });
const board = (...items) => ({ title: "HUD", sourceDir: "/p", sections: [{ title: null, items }] });
const answer = (verdict, more = {}) => ({ verdict, pick: null, comment: "", notes: [], earlier: null, ...more });
const carry = (before, review, after) => matchAnswers(itemsOf(after), JSON.parse(JSON.stringify(packAnswers(itemsOf(before), review))));

test("answers follow their files when items are reordered or renamed", () => {
  const review = { item: answer("changes", { comment: "about a" }), "item-2": answer("approve") };
  const next = carry(board(item("item", "single", [file("a.png")]), item("item-2", "single", [file("b.png")])), review,
    board(item("item", "single", [file("b.png")]), item("new-name", "single", [file("a.png")])));
  assert.equal(next.item.verdict, "approve");
  assert.equal(next["new-name"].comment, "about a");
});

test("answers survive a move to another folder level", () => {
  const next = carry(board(item("x", "single", [file("ui/x.png", "h1")])), { x: answer("approve") },
    board(item("x", "single", [file("x.png", "h1")])));
  assert.equal(next.x.verdict, "approve");
});

test("a changed file resets its item and keeps the last answer to show", () => {
  const pair = hash => board(item("hud", "pair", [file("b.png"), file("a.png", hash)]), item("ok", "single", [file("c.png")]));
  const review = { hud: answer("changes", { comment: "too dark" }), ok: answer("approve") };
  const second = carry(pair("1"), review, pair("2"));
  assert.equal(statusOfEntry(second.hud), null);
  assert.equal(second.hud.earlier.comment, "too dark");
  assert.equal(second.ok.verdict, "approve");
  // Another round without an answer in between still shows it.
  assert.equal(carry(pair("2"), second, pair("3")).hud.earlier.comment, "too dark");
});

test("swapping before and after doesn't keep the answer", () => {
  const next = carry(board(item("x", "pair", [file("a.png"), file("b.png")])), { x: answer("approve") },
    board(item("x", "pair", [file("b.png"), file("a.png")])));
  assert.equal(next.x, undefined);
});

test("missing or broken saves start blank", () => {
  for (const saved of [null, undefined, {}, { items: 3 }]) assert.deepEqual(matchAnswers([], saved), {});
});

test("feedback text", () => {
  const items = [
    item("fix", "pair", [file("Before/f.png"), file("After/f.png")]),
    item("logo", "choice", [file("a.png", "a", "Red"), file("b`c.png", "b", "Blue")]),
    item("none", "choice", [file("d.png", "d", "D"), file("e.png", "e", "E")]),
    item("clip", "single", [file("clip.mp4")], "video"),
    item("line", "pair", [file("1.ogg"), file("2.ogg")], "audio"),
    item("open", "single", [file("open.png")]),
  ];
  const it = board(...items);
  const spot = { x: 412, y: 96, w: 640, h: 360, file: 1, text: "off by one\nhere" };
  const review = {
    fix: answer("changes", { comment: "too dark", notes: [spot, { ...spot, text: "  " }] }),
    logo: answer("approve", { pick: 1 }),
    none: answer("changes"),
    clip: answer("approve", { notes: [{ t: 1.239, text: "cut" }, { ...spot, file: 0, t: 61, text: "glitch" }] }),
    line: answer(null, { notes: [{ t: 0.5, file: 0, text: "click" }] }),
  };
  assert.equal(buildMarkdown({ board: it, labelSlug: "game", slug: "hud", round: 2 }, itemsOf(it), review), `# Review feedback: HUD

Board \`game/hud\`, round 2. Paths are relative to \`/p\`.

1. **Changes requested:** fix
   - Before: \`Before/f.png\`
   - After: \`After/f.png\`
   - Comment: too dark
   - Spot x 412, y 96 of 640x360 in \`After/f.png\`: off by one
     here
2. **Changes requested:** none
   - None of these: \`d.png\`, \`e.png\`
3. **Comment only:** line
   - Before: \`1.ogg\`
   - After: \`2.ogg\`
   - At 0:00.50 in \`1.ogg\`: click
4. **Picked:** logo
   - Picked: \`\` b\`c.png \`\`
   - Not picked: \`a.png\`
5. **Approved:** clip
   - File: \`clip.mp4\`
   - At 0:01.23: cut
   - Spot x 412, y 96 of 640x360 at 1:01.00: glitch

Not reviewed yet (1):

- open: \`open.png\`
`);
  assert.deepEqual(saidLines(items[1], review.logo), ["Picked option 2, Blue"]);
});

test("clock never rounds up to a later moment", () => {
  assert.equal(clock(59.999), "0:59.99");
  assert.equal(clock(0.29), "0:00.29");
});

const signs = (rows, a, b) => rows.map(row => row.same ? ` ${b[row.new]}` : (row.old != null ? `-${a[row.old]}` : "") + (row.new != null ? `+${b[row.new]}` : ""));

test("text comparison", () => {
  const a = ["one", "two", "three", "four", "five"], b = ["zero", "one", "three", "four!", "five", "six"];
  const rows = compareText(a, b);
  assert.deepEqual(signs(rows, a, b), ["+zero", " one", "-two", " three", "-four+four!", " five", "+six"]);
  assert.deepEqual(rows[4].words, [[["four", false]], [["four", false], ["!", true]]]);
  assert.deepEqual(signs(oneColumn(compareText(["a", "b", "end"], ["c", "d", "end"])), ["a", "b"], ["c", "d", "end"]), ["-a", "-b", "+c", "+d", " end"]);
  assert.equal(compareWords("completely different", "nothing shared here"), null);
  assert.deepEqual(compareText([], []), []);
});

test("text comparison rebuilds both files from random edits", () => {
  let seed = 7;
  const random = n => (seed = seed * 48271 % 2147483647) % n;
  for (let run = 0; run < 300; run++) {
    const [a, b] = [0, 0].map(() => Array.from({ length: random(12) }, () => "abc"[random(3)]));
    const rows = compareText(a, b), keep = side => rows.map(row => row[side]).filter(i => i != null);
    assert.deepEqual([keep("old"), keep("new")], [a, b].map(list => list.map((_, i) => i)));
    assert.ok(rows.every(row => !row.same || a[row.old] === b[row.new]));
    // As many shared lines as a plain table search finds, so no change looks bigger than it is.
    const best = Array.from({ length: a.length + 1 }, () => Array(b.length + 1).fill(0));
    a.forEach((x, i) => b.forEach((y, j) => best[i + 1][j + 1] = x === y ? best[i][j] + 1 : Math.max(best[i][j + 1], best[i + 1][j])));
    assert.equal(rows.filter(row => row.same).length, best[a.length][b.length]);
  }
});

test("unrelated big files stay quick and still line up", () => {
  const big = letter => ["start", ...Array.from({ length: 30000 }, (_, i) => letter + i), "end"];
  const from = Date.now(), rows = compareText(big("a"), big("b"));
  assert.ok(Date.now() - from < 5000);
  assert.deepEqual([rows.length, rows.filter(row => row.same).length], [30002, 2]);
});

test("line endings, blank ends and folding", () => {
  assert.deepEqual(splitLines("a\r\nb\n\nc\n"), ["a", "b", "", "c"]);
  assert.deepEqual(splitLines(""), []);
  const lines = Array.from({ length: 30 }, (_, i) => `line ${i}`), next = lines.with(14, "line changed");
  const parts = foldRows(compareText(lines, next));
  assert.deepEqual(parts.map(part => [part.rows.length, !!part.folded]), [[11, true], [3, false], [1, false], [3, false], [12, true]]);
  assert.equal(foldRows(compareText(lines, lines)).length, 1);
});

test("comments on lines", () => {
  const it = board(item("copy", "pair", [file("Before/a.md"), file("After/a.md")], "text"), item("solo", "single", [file("b.md")], "text"));
  const text = buildMarkdown({ board: it, labelSlug: "game", slug: "hud", round: 1 }, itemsOf(it), {
    copy: answer("changes", { notes: [{ line: 12, file: 1, text: "shorter" }] }),
    solo: answer(null, { notes: [{ line: 3, file: 0, text: "typo" }] }),
  });
  assert.match(text, /- Line 12 in `After\/a\.md`: shorter\n/);
  assert.match(text, /- Line 3: typo\n/);
});

test("the sound you hear is never nudged or cut to keep a pair together", () => {
  const makePlayer = new Function("requestAnimationFrame", "cancelAnimationFrame", `${page.match(/function makePlayer[\s\S]*?\n}\n/)[0]}; return makePlayer;`);
  // A clip that runs a little fast or slow, like two real ones started together.
  class Clip {
    time = 0; speed = 1; paused = true; muted = false; moves = 0;
    constructor(more) { Object.assign(this, more); }
    get currentTime() { return this.time; }
    set currentTime(t) { this.time = t; if (!this.muted && t < this.duration) this.moves++; } // Stopping at the end cuts nothing.
    get playbackRate() { return this.speed; }
    set playbackRate(value) { if (value !== this.speed && !this.muted) this.moves++; this.speed = value; }
    get ended() { return this.time >= this.duration; }
    addEventListener() {}
    async play() { this.paused = false; }
    pause() { this.paused = true; }
    run(dt) { if (!this.paused) this.time = Math.min(this.duration, this.time + dt * this.speed * this.pace); if (this.ended) this.paused = true; }
  }
  for (const [first, second] of [[5, 5], [5, 3], [3, 5]]) {
    for (const pace of [.9, 1.15]) {
      let frame;
      const before = new Clip({ duration: first, pace: 1, muted: true }), after = new Clip({ duration: second, pace });
      const player = makePlayer(next => frame = next, () => frame = null)([before, after], () => {});
      const run = seconds => { for (let i = 0; i < seconds * 60 && player.playing; i++) { before.run(1 / 60); after.run(1 / 60); frame(); } };
      const name = `${first} and ${second} seconds, pace ${pace}`;
      player.play();
      run(2);
      assert.equal(after.moves, 0, name);
      assert.ok(Math.abs(before.time - after.time) < .1, `${name}: ${before.time} and ${after.time}`);
      after.muted = true; before.muted = false; // A swap.
      run(.1);
      assert.equal(before.speed, 1, name);
      before.muted = true; after.muted = false;
      run(.1);
      after.moves = 0;
      run(9);
      assert.equal(after.moves, 0, name);
      assert.equal(player.playing, false, name);
    }
  }
});
