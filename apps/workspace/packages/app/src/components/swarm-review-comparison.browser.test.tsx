import React from "react";
import {cleanup,render} from "@testing-library/react";
import {afterEach,beforeEach,expect,it,vi} from "vitest";
import {page,userEvent} from "vitest/browser";
import {comparisonFixture} from "./swarm-review-comparison.fixture";
import {SwarmReviewComparison} from "./swarm-review-comparison";
import {copyToClipboard} from "@/utils/copy-to-clipboard";

vi.mock("@/utils/copy-to-clipboard", () => ({copyToClipboard: vi.fn(async () => {})}));

beforeEach(()=>vi.stubGlobal("React",React));
afterEach(cleanup);

it("copies a file reference only with exact dissent and retires the draft on report loss", async () => {
  await page.viewport(390, 844);
  const detail = comparisonFixture();
  const quote = "See src/reader.ts:12 for the index.";
  detail.attempts[0].reviewerEvidence = quote;
  const view = (record = detail) => <SwarmReviewComparison detail={record} workspaceId="workspace" runId="run" />;
  const {rerender} = render(view());
  const button = (name: string) => page.getByRole("button", {name, exact: true});
  const input = (name: string) => page.getByRole("textbox", {name, exact: true});
  await button("Open comparison").click();
  await button("First reviewer: first / fixture: Fixture A").click();
  await button("Second reviewer: second / fixture: Fixture B").click();
  await input("New control").fill("Index");
  await button("Add control").click();
  await button("First reviewer supports Index").click();
  await button("Second reviewer disputes Index").click();
  await input("First reviewer exact quote for Index").fill(quote);
  await input("Second reviewer exact quote for Index").fill("lacks an index.");
  const source = input("First reviewer source reference for Index");
  await source.fill("/src/reader.ts:12");
  await expect.element(button("Copy follow-up")).toBeDisabled();
  await source.fill("src/reader.ts:12");
  await expect.element(button("Copy follow-up")).toBeEnabled();
  (button("Copy follow-up").element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(page.getByText("Follow-up copied.")).toBeVisible();
  expect(copyToClipboard).toHaveBeenCalledOnce();
  expect(copyToClipboard).toHaveBeenCalledWith(expect.stringContaining("Reported source: src/reader.ts:12\nExact quote:\n" + quote));

  const stripped = {...detail, attempts: detail.attempts.map(attempt => ({...attempt, reviewerEvidence: undefined}))};
  rerender(view(stripped));
  await expect.element(button("Copy follow-up")).not.toBeInTheDocument();
  rerender(view());
  await button("Open comparison").click();
  await expect.element(button("Copy follow-up")).not.toBeInTheDocument();
  expect(copyToClipboard).toHaveBeenCalledOnce();
});

it("selects two models and compares only exact evidence without submitting anything",async()=>{
  await page.viewport(390,844);
  const detail=comparisonFixture();
  const {rerender}=render(<SwarmReviewComparison detail={detail} workspaceId="workspace" runId="run" />);
  const button=(name:string)=>page.getByRole("button",{name,exact:true});
  await button("Open comparison").click();
  await button("First reviewer: first / fixture: Fixture A").click();
  await expect.element(button("Second reviewer: third / fixture: Fixture A")).toBeDisabled();
  await button("Second reviewer: second / fixture: Fixture B").click();
  await expect.element(page.getByText("The manual has a contents page.")).toBeVisible();
  await expect.element(page.getByText("The manual lacks an index.")).toBeVisible();
  await expect.element(page.getByText(/This is an operator judgment/)).not.toBeInTheDocument();
  await page.getByRole("textbox",{name:"New control"}).fill("Index");
  await button("Add control").click();
  await button("First reviewer supports Index").click();
  await button("Second reviewer disputes Index").click();
  await page.getByRole("textbox",{name:"First reviewer exact quote for Index"}).fill("has a contents page.");
  await page.getByRole("textbox",{name:"Second reviewer exact quote for Index"}).fill("no index");
  await expect.element(page.getByText("Evidence incomplete")).toBeVisible();
  await page.getByRole("textbox",{name:"Second reviewer exact quote for Index"}).fill("lacks an index.");
  await expect.element(page.getByText("Dissent")).toBeVisible();
  await button("Second reviewer supports Index").click();
  await expect.element(page.getByText("Agreement: both support")).toBeVisible();
  rerender(<SwarmReviewComparison detail={detail} workspaceId="different" runId="run" />);
  await expect.element(page.getByTestId("review-comparison")).not.toBeInTheDocument();
});

it("labels a repeated finding and retains the other control when the original is removed", async () => {
  await page.viewport(390, 844);
  render(<SwarmReviewComparison detail={comparisonFixture()} workspaceId="workspace" runId="run" />);
  const button = (name: string) => page.getByRole("button", {name, exact:true});
  const input = (name: string) => page.getByRole("textbox", {name, exact:true});
  await button("Open comparison").click();
  await button("First reviewer: first / fixture: Fixture A").click();
  await button("Second reviewer: second / fixture: Fixture B").click();
  for (const name of ["Index", "Table of contents"]) {
    await input("New control").fill(name);
    await button("Add control").click();
    await button("First reviewer supports " + name).click();
    await button("Second reviewer disputes " + name).click();
    await input("First reviewer exact quote for " + name).fill("has a contents page.");
    await input("Second reviewer exact quote for " + name).fill("lacks an index.");
  }
  const duplicate = page.getByText("Same evidence as: Index");
  await expect.element(duplicate).toBeVisible();
  await button("Copy follow-up").click();
  expect(copyToClipboard).toHaveBeenLastCalledWith(expect.stringContaining("Dissent: Index\nSame evidence: Table of contents"));
  await button("Remove Index").click();
  await expect.element(duplicate).not.toBeInTheDocument();
  await expect.element(page.getByText("Dissent", {exact:true})).toBeVisible();
  await button("Copy follow-up").click();
  expect(copyToClipboard).toHaveBeenLastCalledWith(expect.stringContaining("Dissent: Table of contents"));
}, 15_000);
