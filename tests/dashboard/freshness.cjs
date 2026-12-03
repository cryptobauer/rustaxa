// Run with Node.js and Playwright with Chromium installed.
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");
const path = require("node:path");
const { chromium } = require("playwright");

const origin = "http://localhost:12345";
const assets = path.resolve(__dirname, "../../crates/rustaxa-public-api/src/dashboard_assets");
const timestamp = Date.UTC(2026, 0, 1, 12, 34, 56);
const browserTime = new Date("2030-01-01T00:00:00Z");

function observeFreshness() {
  window.freshnessTransitions = [];
  new MutationObserver(() => {
    const label = document.getElementById("freshness");
    if (!label) return;
    const state = label.dataset.state ?? null;
    const text = label.innerText;
    const previous = window.freshnessTransitions.at(-1);
    if (previous?.state !== state || previous?.text !== text) {
      window.freshnessTransitions.push({ at: performance.now(), state, text });
    }
  }).observe(document, {
    subtree: true,
    childList: true,
    characterData: true,
    attributes: true,
    attributeFilter: ["data-state"],
  });
}

function neverLive(transitions) {
  assert(transitions.length > 0);
  assert(transitions.every(({ state, text }) => state !== "live" && !text.startsWith("Live")),
    JSON.stringify(transitions));
}

async function until(read, description) {
  const deadline = Date.now() + 5000;
  for (;;) {
    const result = await read();
    if (result) return result;
    assert(Date.now() < deadline, description);
    await sleep(10);
  }
}

async function fixture(browser) {
  const page = await browser.newPage({ locale: "en-US" });
  await page.clock.install({ time: browserTime });
  await page.clock.pauseAt(new Date(browserTime.getTime() + 1000));
  await page.addInitScript(observeFreshness);
  const requests = [];
  await page.route(origin + "/**", async (route) => {
    const name = new URL(route.request().url()).pathname.slice(1) || "index.html";
    if (name === "snapshot.json") {
      requests.push(route);
    } else {
      await route.fulfill({ path: path.join(assets, name) });
    }
  });
  await page.goto(origin);

  const transitions = () => page.evaluate(() => window.freshnessTransitions);
  const state = () => page.locator("#freshness").getAttribute("data-state");
  const advance = (ms) => page.clock.runFor(ms);
  const poll = () => page.evaluate(() => { void poll(); });

  async function deliver(sequence, age, expected) {
    const request = await until(() => requests.shift(), "No snapshot request");
    const response = page.waitForResponse(origin + "/snapshot.json");
    await request.fulfill({
      json: { schema: 1, instance: "fixture", sequence, sampled_at_ms: timestamp + (sequence - 1) * 1000 },
      headers: age == null ? {} : { "x-rustaxa-snapshot-age-ms": String(age) },
    });
    await response;
    await until(() => page.evaluate(() => !polling), "Snapshot processing did not finish");
    if (expected === "stale") neverLive(await transitions());
    if (expected) assert.equal(await state(), expected, JSON.stringify(await transitions()));
  }

  return { page, transitions, state, advance, poll, deliver, requests };
}

async function run() {
  const browser = await chromium.launch({ args: ["--no-sandbox"] });
  const evidence = {};
  try {
    const old = await fixture(browser);
    try {
      await old.deliver(1, 600000, "stale");
      for (let second = 1; second <= 4; second++) {
        await old.advance(1000);
        await old.deliver(1, 600000 + second * 1000, "stale");
      }
    } finally {
      evidence.staleFirstLoad = await old.transitions();
      await old.page.close();
    }

    const delayed = await fixture(browser);
    await until(() => delayed.requests.length, "No delayed snapshot request");
    await delayed.advance(350);
    await delayed.deliver(2, 2750, "stale");
    evidence.delayedResponse = await delayed.transitions();
    await delayed.page.close();

    const threshold = await fixture(browser);
    await threshold.deliver(3, 2900, "live");
    const firstLive = (await threshold.transitions()).at(-1);
    await threshold.advance(50);
    await threshold.poll();
    await threshold.deliver(3, 0, "live"); // A repeated sequence cannot extend the deadline.
    await threshold.advance(49);
    assert.equal(await threshold.state(), "live");
    await threshold.advance(1);
    assert.equal(await threshold.state(), "stale");
    assert.equal((await threshold.transitions()).at(-1).at - firstLive.at, 100);
    await threshold.poll();
    await threshold.deliver(4, 10, "live");
    evidence.deadlineAndRecovery = await threshold.transitions();
    assert.equal(evidence.deadlineAndRecovery.at(-1).text, "Live · 12:34:59 UTC");

    await threshold.advance(1000);
    await threshold.deliver(4, 1010);
    await threshold.advance(1000);
    await threshold.deliver(4, 2010);
    await threshold.advance(990);
    assert.equal(await threshold.state(), "stale");
    const secondTab = await fixture(browser);
    await secondTab.deliver(4, 3000, "stale");
    await secondTab.advance(1000);
    await secondTab.deliver(4, 4000, "stale");
    evidence.secondTab = await secondTab.transitions();

    const missing = await fixture(browser);
    await missing.deliver(1, null, "stale");
    evidence.unknownAge = await missing.transitions();
  } finally {
    console.log(JSON.stringify(evidence, null, 2));
    await browser.close();
  }
}

if (require.main === module) {
  run().catch((error) => {
    console.error(error);
    process.exitCode = 1;
  });
}
module.exports = { observeFreshness, neverLive };
