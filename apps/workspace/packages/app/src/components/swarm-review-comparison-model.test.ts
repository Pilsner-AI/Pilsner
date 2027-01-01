import {expect,it} from "vitest";
import {collectReviewers, comparisonResult, formatFollowUp, independentReviewers, repeatedEvidence, sourceReference, supportedClaim} from "./swarm-review-comparison-model";
import {comparisonFixture} from "./swarm-review-comparison.fixture";

it("requires an exact bounded path in the report and in the selected quote", () => {
  const finding = "supports" as const;
  const source = "src/reader.ts:12";
  const report = "See `src/reader.ts:12` for the parser. Elsewhere other.ts:8 has tests.";
  expect(sourceReference({ finding, quote: source, reference: source }, report)).toBe(source);
  for (const surrounding of ["/", "../", "https://example.test/", "C:/", "x/"]) {
    expect(sourceReference({ finding, quote: source, reference: source }, surrounding + source)).toBeNull();
  }
  for (const suffix of [":7", "3", "/nested", "#anchor"]) {
    expect(sourceReference({ finding, quote: source, reference: source }, source + suffix)).toBeNull();
  }
  expect(sourceReference({ finding, quote: source, reference: "other.ts:8" }, report)).toBeNull();
  for (const reference of ["../reader.ts", "src/../reader.ts", "file.ts:0", "file.ts\n", "src\\reader.ts", "a%2fb.ts"]) {
    expect(sourceReference({ finding, quote: reference, reference }, reference)).toBeNull();
  }
});

it("copies only supported dissent with exact quotes and linked references", () => {
  const [a, b] = collectReviewers(comparisonFixture(), "workspace", "run");
  const quote = "Use src/reader.ts:12\nfor this behavior.";
  const first = { ...a, report: quote };
  const dissent = { id: 1, name: "Index", left: { finding: "supports", quote, reference: "src/reader.ts:12" },
    right: { finding: "disputes", quote: "lacks an index." } } as const;
  const agreement = { ...dissent, name: "Shared", right: { ...dissent.right, finding: "supports" as const } };
  const copy = formatFollowUp("run", [dissent, agreement], first, b);
  expect(copy).toContain("Dissent: Index");
  expect(copy).toContain(quote);
  expect(copy).toContain("Reported source: src/reader.ts:12");
  expect(copy).not.toContain("Shared");
  expect(formatFollowUp("run", [dissent], a, b)).toBeNull();
  expect(formatFollowUp("run", [{ ...dissent, left: { ...dissent.left, reference: "src/reader.ts" } }], first, b)).toBeNull();
});

it("rejects other scopes, incomplete provenance and duplicated attempt ids",()=>{
  const fixture=comparisonFixture();
  const [a,b]=fixture.attempts;
  expect(collectReviewers(fixture,"different","run")).toEqual([]);
  expect(collectReviewers(fixture,"workspace","different")).toEqual([]);
  const modified={...fixture,attempts:[a,a,{...b,id:"d",status:"running"},{...b,id:"e",reviewerEvidence:undefined},
    {...b,id:"f",runId:"different"},{...b,id:"g",reviewer:{...b.reviewer!,model:""}},{...b,id:"h",reviewerEvidence:"\u00e9".repeat(2049)}]};
  expect(collectReviewers(modified,"workspace","run")).toEqual([]);
  expect(collectReviewers(fixture,"workspace","run")).toHaveLength(3);
});

it("groups repeated evidence without merging reviewer attestations, verdicts or different citations", () => {
  const [a, b] = collectReviewers(comparisonFixture(), "workspace", "run");
  const quote = "guide.md:2 and guide.md:3 describe recovery.";
  const first = {...a, report:quote};
  const second = {...b, report:quote};
  const claim = {finding:"supports", quote, reference:"guide.md:2"} as const;
  const original = {id:1, name:"Recovery", left:claim, right:{...claim, finding:"disputes"}} as const;
  const copy = {...original, id:2, name:"Recovery steps"};
  const nextLine = {...original, id:3, name:"Next line", left:{...claim, reference:"guide.md:3"}};
  const changed = {...original, id:4, name:"Different judgment", right:claim};
  const incomplete = {...original, id:5, name:"Incomplete", left:{...claim, quote:"Not in report"}};
  const controls = [original, copy, nextLine, changed, incomplete];
  const repeated = repeatedEvidence(controls, first, second);
  expect([...repeated.keys()]).toEqual([copy.id]);
  expect(repeated.get(copy.id)).toBe(original);
  const text = formatFollowUp("run", controls, first, second)!;
  expect(text.match(/^Dissent:/gm)).toHaveLength(2);
  expect(text).toContain("Same evidence: Recovery steps");
  expect(text).toContain("Reported source: guide.md:3");
  expect(text.match(/attempt a\)/g)).toHaveLength(2);
  expect(text.match(/attempt b\)/g)).toHaveLength(2);
  const invalid = {...copy, left:{...claim, reference:"guide.md:4"}};
  expect(formatFollowUp("run", [original, invalid], first, second)).toBeNull();
});

it("discards reports for superseded, ambiguous, or misattributed reviews",()=>{
  const detail=comparisonFixture();
  const [a,b,c]=detail.attempts;
  const reports=()=>collectReviewers(detail,"workspace","run").map(r=>r.id);
  detail.attempts.push({...a,id:"retired",attempt:2,status:"queued"});
  expect(reports()).toEqual(["b","c"]);
  detail.attempts.push({...b,id:"conflicting"});
  expect(reports()).toEqual(["c"]);
  c.reviewer!.agentId="other";
  expect(reports()).toEqual([]);
  c.reviewer!.agentId="agent-c";
  c.reviewer!.provider="elsewhere";
  expect(reports()).toEqual([]);
});

it("requires distinct agents and distinct recorded models",()=>{
  const [a,b,c]=collectReviewers(comparisonFixture(),"workspace","run");
  expect(independentReviewers(a,b)).toBe(true);
  expect(independentReviewers(a,c)).toBe(false);
  expect(independentReviewers(a,{...b,agentId:a.agentId})).toBe(false);
  expect(independentReviewers(a,{...b,model:" fixture A "})).toBe(false);
});

it("reports dissent only with two exact quotes and never counts operator evaluation as a report",()=>{
  const fixture=comparisonFixture();
  const [a,b]=collectReviewers(fixture,"workspace","run");
  const base={id:1,name:"Index",left:{finding:"supports",quote:"has a contents page."},right:{finding:"disputes",quote:"lacks an index."}} as const;
  expect(comparisonResult(base,a,b)).toBe("Dissent");
  expect(comparisonResult({...base,right:{...base.right,finding:"supports"}},a,b)).toBe("Agreement: both support");
  expect(comparisonResult({...base,left:{...base.left,finding:"disputes"}},a,b)).toBe("Agreement: both dispute");
  expect(comparisonResult({...base,right:{...base.right,quote:""}},a,b)).toBe("Evidence incomplete");
  expect(supportedClaim({...base.left,quote:fixture.evaluations[0].reason!},a.report)).toBeNull();
  expect(supportedClaim({...base.right,quote:"Lacks an index."},b.report)).toBeNull();
  expect(supportedClaim({...base.right,quote:"lacks an index. "},b.report)).toBeNull();
});
