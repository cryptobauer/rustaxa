const assert = require("node:assert/strict");

// Record the inspector at each mutation checkpoint before the browser can paint.
function observeInspector() {
  window.inspectorTransitions = [];
  const capture = () => {
    const dialog = document.querySelector("#chain-detail");
    if (!dialog) return;
    const regions = [...dialog.querySelectorAll(".chain-view")].map((view) => view.textContent);
    const transition = {
      open: dialog.open,
      content: regions.join("\n"),
      notice: document.querySelector("#chain-notice")?.textContent,
    };
    const log = window.inspectorTransitions;
    if (JSON.stringify(log.at(-1)) !== JSON.stringify(transition)) log.push(transition);
  };
  new MutationObserver(capture).observe(document, {
    subtree: true, childList: true, characterData: true, attributes: true,
    attributeFilter: ["open", "hidden"],
  });
}

const pageQuery = "?offset=0&limit=25";
const periodPath = "/detail/period/42";
const notice = "Validator restarted. Select an object from the current overview.";

async function restartJourney(fixture, { period, executionHash, pbftHash, hash }, order) {
  const { page, chain, takeRequest, fulfill, respond, advanceOverview, shown, requests } = fixture;
  await page.getByRole("button", { name: /DagBlockPacket .*packet 2/ }).click();
  await page.locator("#finalized-link").click();
  await respond(periodPath, period);
  await chain.getByText("PBFT block identifiers", { exact: true }).click();
  await shown(pbftHash);
  const oldExecution = await chain.getByText("Finalized execution", { exact: true }).elementHandle();
  const oldChainId = await page.evaluate(() => latest.chain_id);
  await chain.getByText("Certificate", { exact: true }).click();
  const oldCertificate = await takeRequest(periodPath + "/certificate" + pageQuery);
  let oldOverview;
  let oldOverviewArrived;
  if (order === "nested") {
    await chain.getByText("Finalized DAG order", { exact: true }).click();
    const dagHash = hash(933);
    await respond(periodPath + "/dag" + pageQuery, {
      period: "42", items: [{ hash: dagHash, index: "0" }], next_offset: null,
    });
    await chain.getByRole("link", { name: dagHash, exact: true }).click();
    await respond("/detail/dag/" + dagHash + pageQuery, {
      hash: dagHash, period: "42", items: [], next_offset: null,
    });
    await shown("This block has no transactions.");
  }

  const replacement = { ...period, hash: hash(901), proposer: "0x" + "92".repeat(20) };
  const execution = { period: "42", number: "42", hash: hash(902), gas_used: "0", items: [], next_offset: null };
  if (order === "detail-first") {
    const oldSample = await page.evaluate(() => ({ ...latest, sequence: latest.sequence + 1 }));
    await page.route("**/snapshot.json", (route) => {
      oldOverview = () => route.fulfill({ json: oldSample, headers: { "x-rustaxa-snapshot-age-ms": "0" } });
    }, { times: 1 });
    oldOverviewArrived = page.waitForResponse((response) => response.url().endsWith("/snapshot.json"));
    await page.evaluate(() => { void poll(); });
    await chain.getByText("Finalized execution", { exact: true }).click();
    const reachedReplacement = await takeRequest(periodPath + "/execution" + pageQuery);
    // Even a successful response must not supply data for the wrong process.
    await fulfill(reachedReplacement, execution, "available", 200, "replacement");
    await page.getByText(notice, { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => latest.instance), "fixture");
    await oldOverview();
    await oldOverviewArrived;
    await page.waitForFunction(() => !polling);
    assert.equal(await page.evaluate(() => latest.instance), "fixture");
    assert.equal(await page.evaluate(() => currentInstance), "replacement");
  } else {
    await advanceOverview(42, "replacement");
    await page.getByText(notice, { exact: true }).waitFor();
    await oldExecution.evaluate((summary) => summary.click());
  }

  assert.equal(await page.locator("#chain-detail").evaluate((dialog) => dialog.open), false);
  assert.equal(await page.locator("#chain-views").evaluate((root) => root.childElementCount), 0);
  assert.equal(await page.evaluate(() => document.activeElement.id), "pause");
  await fulfill(oldCertificate, { period: "42", hash: pbftHash, round: "83772", items: [] });
  await page.waitForFunction(() => window.certificateResponses === 1);
  assert.equal(await page.locator("#chain-views").evaluate((root) => root.childElementCount), 0);
  // The waterfall stays pinned, but its old links cannot start a new inspector.
  await page.locator("#trace-reference-list a").first().click();
  assert.equal(await page.locator("#chain-detail").evaluate((dialog) => dialog.open), false);
  assert.equal(requests.length, 0);
  if (order === "detail-first") await advanceOverview(42, "replacement");
  assert.equal(await page.evaluate(() => latest.chain_id), oldChainId);
  await page.locator("#finalized-link").click();
  await fulfill(await takeRequest(periodPath), replacement, "available", 200, "replacement");
  await chain.getByText("Finalized execution", { exact: true }).click();
  await fulfill(await takeRequest(periodPath + "/execution" + pageQuery), execution, "available", 200, "replacement");
  await shown(execution.hash);
  await chain.getByText("PBFT block identifiers", { exact: true }).click();
  await shown(replacement.hash);
  await fixture.capture("restart-" + order);

  const transitions = await page.evaluate(() => window.inspectorTransitions);
  assert(transitions.some((entry) => entry.content.includes(period.proposer)));
  assert(transitions.some((entry) => !entry.open && !entry.content && entry.notice === notice));
  assert(transitions.some((entry) => entry.content.includes(execution.hash)));
  for (const entry of transitions) {
    const old = entry.content.includes(period.proposer) || entry.content.includes(pbftHash);
    const current = [replacement.proposer, replacement.hash, execution.hash].some((field) => entry.content.includes(field));
    assert(!(old && current), JSON.stringify(entry));
    assert(!entry.content.includes("83772") && !entry.content.includes(executionHash));
    if (entry.notice === notice) assert.equal(entry.content, "");
  }
  if (process.env.DRILLDOWN_SCREENSHOTS) {
    const path = require("node:path");
    require("node:fs").writeFileSync(path.join(process.env.DRILLDOWN_SCREENSHOTS, "restart-" + order + ".json"),
      JSON.stringify(transitions, null, 2));
  }
  console.log("PASS same-chain restart", order, "with", transitions.length, "inspector transitions");
}

async function transferJourney(fixture, { transaction, transactionPath, emitter, hash }) {
  const { page, chain, respond } = fixture;
  const signature = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";
  const zero = "0x" + "0".repeat(40);
  const padded = (address) => "0x" + "0".repeat(24) + address.slice(2);
  const large = (1n << 255n) + 731n;
  const value = hash(large);
  const topics = [signature, padded(emitter), padded(zero)];
  const mint = [signature, padded(zero), padded(emitter), value];
  const entries = [
    { topics, data: value, interpretation: "ERC-20", from: emitter, to: zero, field: "Raw amount" },
    { topics: mint, data: "0x", interpretation: "ERC-721", from: zero, to: emitter, field: "Token ID" },
    { topics: [signature.slice(0, -1) + "0", ...topics.slice(1)], data: value },
    { topics: [signature, "0x1" + topics[1].slice(3), topics[2]], data: value },
    { topics: [signature, topics[1], topics[2].slice(0, -2)], data: value },
    { topics: topics.slice(0, 2), data: value },
    { topics: [...mint, hash(8)], data: "0x" },
    { topics, data: value.slice(0, -2) },
    { topics, data: value + "00" },
    { topics: [...mint.slice(0, 3), value.slice(0, -2)], data: "0x" },
    { topics: mint, data: value },
    { topics, data: value, omitted_data_bytes: 1 },
  ];
  await page.getByRole("button", { name: /DagBlockPacket .*packet 2/ }).click();
  await page.locator("#trace-reference-list").getByRole("link", { name: "Transaction " + transaction.hash }).click();
  await respond(transactionPath + pageQuery, { ...transaction, next_offset: null, items: entries.map((entry, index) => ({
    index: String(index), address: emitter, topics: entry.topics, data: entry.data,
    omitted_data_bytes: entry.omitted_data_bytes ?? 0,
  })) });
  for (const [index, entry] of entries.entries()) {
    const log = chain.locator("details").filter({ has: page.getByText("Log index " + index, { exact: true }) });
    await log.locator("summary").click();
    assert.equal(await log.locator("dd").nth(0).innerText(), emitter);
    assert.equal(await log.locator("dd").nth(1).innerText(), entry.data);
    assert.deepEqual(await log.locator("code").allTextContents(), entry.topics);
    if (entry.omitted_data_bytes) assert.match(await log.innerText(), /1 event data bytes omitted\./);
    if (entry.interpretation) {
      const label = entry.interpretation + "-style Transfer interpretation";
      assert.equal(await log.getByRole("heading", { name: label, exact: true }).isVisible(), true);
      assert.deepEqual(await log.locator("dt").allTextContents(), ["Emitter", "Event data", "From", "To", entry.field]);
      assert.deepEqual((await log.locator("dd").allTextContents()).slice(2), [entry.from, entry.to, large.toString()]);
    } else {
      assert.equal(await log.getByRole("heading", { name: /Transfer interpretation/ }).count(), 0);
    }
  }
  console.log("PASS two Transfer interpretations, mint and burn endpoints, exact amount, and raw invalid logs");
}

async function restartPaging(fixture, { period, executionHash }, action) {
  const { page, chain, takeRequest, fulfill, respond, button, shown } = fixture;
  await page.locator("#finalized-link").click();
  await respond(periodPath, period);
  await chain.getByText("Finalized execution", { exact: true }).click();
  const route = periodPath + "/execution";
  const execution = { period: "42", number: "42", hash: executionHash, items: [], next_offset: 25 };
  if (action === "Next page") {
    await respond(route + pageQuery, execution);
    await shown(executionHash);
  } else {
    await respond(route + pageQuery, null, "busy", 503);
  }
  await button(action).click();
  const query = action === "Next page" ? "?offset=25&limit=25" : pageQuery;
  await fulfill(await takeRequest(route + query), null, "restarted", 409, "replacement");
  await page.getByText(notice, { exact: true }).waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await page.locator("#chain-views").evaluate((root) => root.childElementCount), 0);
  assert.equal(await page.evaluate(() => document.activeElement.id), "pause");
  console.log("PASS replacement during", action.toLowerCase());
}

module.exports = { observeInspector, restartJourney, restartPaging, transferJourney };
