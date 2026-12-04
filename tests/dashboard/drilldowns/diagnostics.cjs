const assert = require("node:assert/strict");

const pageQuery = "?offset=0&limit=25";
const restartNotice = "Validator restarted. Select an object from the current overview.";

async function openReceipt(fixture, { transaction, transactionPath }) {
  const { page, respond, button } = fixture;
  await page.getByRole("button", { name: /DagBlockPacket .*packet 2/ }).click();
  const source = page.locator("#trace-reference-list").getByRole("link", { name: "Transaction " + transaction.hash });
  await source.focus();
  await page.keyboard.press("Enter");
  await respond(transactionPath + pageQuery, { ...transaction, items: [], next_offset: null });
  await button("Trace execution").waitFor();
  return source;
}

function replayData({ transaction, hash, emitter }) {
  const key = {
    block_hash: transaction.block_hash, transaction_hash: transaction.hash, index: transaction.index,
  };
  const tracePath = "/replay/trace/" + key.block_hash + "/" + key.transaction_hash + "/" + key.index;
  const statePath = tracePath.replace("/trace/", "/state/");
  const frame = { depth: 0, kind: "call", caller: transaction.from, target: emitter,
    context: emitter, value_wei: transaction.value_wei, gas_used: transaction.gas_used, success: true,
    revert_data: null, revert_data_omitted: 0 };
  const delegate = { ...frame, depth: 1, kind: "delegatecall", caller: emitter,
    target: transaction.contract_address, value_wei: "0", gas_used: "567", success: false };
  const balance = (1n << 511n).toString();
  const slot = { slot: hash(761), before: hash(762), after: hash(763) };
  const account = { address: emitter,
    before: { status: "absent" },
    after: { status: "present", balance_wei: balance, nonce: "9007199254740993", code_hash: hash(764) },
    storage: [slot] };
  return { key, tracePath, statePath, frame, delegate, balance, slot, account };
}

async function diagnosticJourney(fixture, fixtures) {
  const { page, chain, requests, advanceOverview, takeRequest, respond, fulfill, button, shown, back, capture } = fixture;
  const { tracePath, statePath, key, frame, delegate, account } = replayData(fixtures);
  await openReceipt(fixture, fixtures);
  await advanceOverview(42);
  assert.equal(requests.length, 0);

  await button("Trace execution").click();
  const trace = await takeRequest(tracePath);
  await shown("Replaying transaction…");
  assert.equal(await button("Cancel replay").isVisible(), true);
  await fulfill(trace, { key, frames: [frame,
    { ...delegate, revert_data: "0x08c379a0", reason: "Access denied <script>", revert_data_omitted: 0 },
    { ...delegate, depth: 2, kind: "create2", revert_data: "0xab", revert_data_omitted: 97 },
  ], omitted: 3 }, "truncated");
  await shown("Replay truncated. Some diagnostic data was omitted.");
  await shown("3 call frames omitted.");
  const nested = chain.locator("details").filter({ hasText: "DELEGATECALL · Depth 1 · Failed" });
  await nested.locator("summary").click();
  assert.deepEqual(await nested.locator("dd").allTextContents(), [delegate.caller, "0",
    delegate.target, "567", delegate.context, "0x08c379a0", "Access denied <script>"]);
  await chain.getByText("CREATE2 · Depth 2 · Failed", { exact: true }).click();
  await shown("97 revert data bytes omitted.");
  await capture("transaction-call-tree");
  await page.keyboard.press("Escape");
  assert.equal(await button("Trace execution").evaluate((node) => node === document.activeElement), true);

  await button("State changes").click();
  await respond(statePath, { key, accounts: [account], omitted: 0 }, "complete");
  await shown("Replay complete.");
  await shown("Account absent");
  await shown(account.after.balance_wei);
  await capture("transaction-state-changes");
  await back();

  await button("State changes").click();
  for (const [status, code, message] of [
    ["busy", 503, "Replay busy. Another diagnostic request is running."],
    ["cancelled", 200, "Replay cancelled."],
    ["unavailable", 200, "Replay unavailable. The validator could not read the required history."],
    ["failed", 200, "Replay failed. The validator could not complete this request."],
    ["unsupported", 200, "Replay unsupported for this transaction."],
  ]) {
    await respond(statePath, null, status, code);
    await shown(message);
    if (status === "unsupported") break;
    assert.equal(requests.length, 0);
    await button("Check again").click();
  }
  assert.equal(await button("Check again").count(), 0);
  await back();

  await button("Trace execution").click();
  for (const target of [ { ...key, block_hash: fixtures.hash(771) },
    { ...key, transaction_hash: fixtures.hash(772) }, { ...key, index: "0" }, { ...key, index: 1 } ]) {
    await respond(tracePath, { key: target, frames: [frame], omitted: 0 }, "complete");
    await shown("Replay failed. Could not read a valid replay response.");
    assert.equal(await chain.locator(".replay-frames").count(), 0);
    await button("Check again").click();
  }
  await respond(tracePath, { key, frames: [frame], omitted: 0, extra: "x".repeat(257 * 1024) }, "complete");
  await shown("Replay failed. Could not read a valid replay response.");
  await back();

  await page.evaluate(() => { window.ignoreReplayAbort = true; });
  await button("State changes").click();
  const old = await takeRequest(statePath);
  await button("Cancel replay").click();
  await shown("Replay cancelled.");
  assert.equal(await button("Check again").evaluate((node) => node === document.activeElement), true);
  assert.equal(await page.evaluate(() => window.replayRequests.at(-1).signal.aborted), true);
  await button("Check again").click();
  await respond(statePath, { key, accounts: [], omitted: 0 }, "complete");
  await shown("No state changes recorded.");
  const cancelledIndex = await page.evaluate(() => window.replayRequests.length - 2);
  await fulfill(old, { key, accounts: [account], omitted: 0 }, "complete");
  await page.waitForFunction((index) => window.replayRequests[index].responded, cancelledIndex);
  assert.equal(await chain.getByText(account.address, { exact: true }).count(), 0);
  await back();

  await button("State changes").click();
  const stale = await takeRequest(statePath);
  await advanceOverview(43, "replacement");
  await page.getByText(restartNotice, { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.id), "pause");
  assert.equal(await page.evaluate(() => window.replayRequests.at(-1).signal.aborted), true);
  await fulfill(stale, { key, accounts: [account], omitted: 0 }, "complete");
  await page.waitForFunction(() => window.replayRequests.at(-1).responded);
  assert.equal(await page.locator("#chain-views").evaluate((node) => node.childElementCount), 0);
  assert.equal(await page.locator("#trace-content").isVisible(), true);
  assert(!await page.evaluate((address) => window.inspectorTransitions.at(-1).content.includes(address), account.address));
  assert.equal(requests.length, 0);
  console.log("PASS explicit replay, diagnostic statuses, exact keys, bounded response, cancellation, and restart");
}

async function narrowDiagnostics(fixture, fixtures) {
  const { page, chain, requests, takeRequest, fulfill, respond, button, shown, capture } = fixture;
  const { tracePath, statePath, key, frame, account, slot } = replayData(fixtures);
  const source = await openReceipt(fixture, fixtures);
  await page.evaluate(() => { window.ignoreReplayAbort = true; });
  await button("Trace execution").focus();
  await page.keyboard.press("Enter");
  const old = await takeRequest(tracePath);
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Execution call tree");
  await page.keyboard.press("Escape");
  assert.equal(await button("Trace execution").evaluate((node) => node === document.activeElement), true);
  assert.equal(await page.evaluate(() => window.replayRequests.at(-1).signal.aborted), true);

  await button("State changes").focus();
  await page.keyboard.press("Enter");
  await respond(statePath, { key, accounts: [account], omitted: 9 }, "truncated");
  await shown("9 account or storage rows omitted.");
  await shown(slot.slot);
  await shown(slot.before);
  await shown(slot.after);
  const fits = await chain.evaluate((node) => node.scrollWidth <= node.clientWidth);
  assert(fits);
  await capture("narrow-state-changes");
  await fulfill(old, { key, frames: [frame], omitted: 0 }, "complete");
  await page.waitForFunction(() => window.replayRequests[0].responded);
  assert.equal(await chain.locator(".replay-frames").count(), 0);
  await page.keyboard.press("Escape");
  assert.equal(await button("State changes").evaluate((node) => node === document.activeElement), true);

  await page.keyboard.press("Enter");
  const wrongInstance = await takeRequest(statePath);
  await fulfill(wrongInstance, null, "restarted", 409, "replacement");
  await page.getByText(restartNotice, { exact: true }).waitFor();
  assert.equal(await page.locator("#chain-views").evaluate((node) => node.childElementCount), 0);
  assert.equal(await source.isVisible(), true);
  assert.equal(requests.length, 0);
  console.log("PASS narrow keyboard replay, state layout, back cancellation, and replay-first restart");
}

module.exports = { diagnosticJourney, narrowDiagnostics };
