// Exercise the consumers of the scoped archive and tooling matchers without native builds.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const root = createRequire(import.meta.url);
const app = createRequire(new URL("../packages/app/package.json", import.meta.url));
function parent(from, name) {
  return createRequire(from.resolve(name + "/package.json"));
}
function checkVersion(load, name, expected) {
  assert.equal(load(name + "/package.json").version, expected);
}

const prebuild = parent(app, "@expo/prebuild-config");
const config = parent(prebuild, "@expo/config");
const plugins = parent(prebuild, "@expo/config-plugins");
const fingerprint = parent(root, "@expo/fingerprint");
const builder = parent(root, "app-builder-lib");
const universal = parent(builder, "@electron/universal");
const eslint = parent(root, "@typescript-eslint/typescript-estree");
const eas = parent(app, "eas-cli");
const oclif = parent(eas, "@oclif/core");
for (const load of [plugins, config]) checkVersion(load, "glob", "14.0.9");
for (const load of [fingerprint, builder, universal, eslint, oclif]) {
  checkVersion(load, "minimatch", "11.0.13");
}
checkVersion(config, "sucrase", "3.35.1");
checkVersion(fingerprint, "glob", "13.0.7");
checkVersion(parent(fingerprint, "glob"), "minimatch", "11.0.13");

const sandbox = mkdtempSync(join(tmpdir(), "pilsner-matchers-"));
function write(name, text) {
  const file = join(sandbox, name);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
  return file;
}
try {
  write("package.json", '{"name":"fixture","version":"1.0.0"}');
  assert.equal(config("./build/Config.js").getDefaultTarget(sandbox), "managed");
  const android = write("android/app/src/main/java/fixture/MainActivity.kt", "package fixture");
  const ios = write("ios/Fixture/AppDelegate.swift", "// fixture");
  write("android/app/build.gradle", "// fixture");
  write("android/app/src/main/AndroidManifest.xml", "<manifest/>");
  write("ios/Fixture.xcodeproj/project.pbxproj", "// fixture");
  assert.equal(config("./build/Config.js").getDefaultTarget(sandbox), "bare");
  assert.equal(plugins("./build/android/Paths.js").getProjectFilePath(sandbox, "MainActivity"), android);
  assert.equal(plugins("./build/ios/Paths.js").getAppDelegateFilePath(sandbox), ios);
  symlinkSync(dirname(app.resolve("expo/package.json")),
    join(dirname(write("node_modules/.keep", "")), "expo"));
  write(".gitignore", "android/\n");
  const workflow = fingerprint("./build/ProjectWorkflow.js");
  assert.equal(await workflow.resolveProjectWorkflowAsync(sandbox, "android", []), "managed");
  rmSync(join(sandbox, ".gitignore"));
  assert.equal(await workflow.resolveProjectWorkflowAsync(sandbox, "android", []), "generic");
  assert.equal(fingerprint("./build/utils/Path.js").isIgnoredPath(".fixture-cache/readme", ["**/.fixture-cache/**"]), true);
  console.log("PASS: Expo legacy config, native file discovery, and fingerprint ignore behavior");

  write("src/nested/value.ts", "export const value: number = 42;\n");
  write("src/excluded.txt", "ignored\n");
  write("tsconfig.json", '{"include":["src/**/*.ts"],"compilerOptions":{"outDir":"lib","module":"commonjs"}}');
  mkdirSync(join(sandbox, "lib/src"), { recursive: true });
  const transform = parent(config, "sucrase");
  execFileSync(process.execPath, [transform.resolve("./bin/sucrase"), "--project", "."],
    { cwd: sandbox, timeout: 30_000 });
  assert.equal(createRequire(join(sandbox, "package.json"))("./lib/src/nested/value.js").value, 42);
  console.log("PASS: Sucrase discovers and compiles recursive TypeScript inputs");

  const { FileMatcher } = builder("./out/fileMatcher.js");
  const include = write("package-data/bin/tool.js", "ok");
  const exclude = write("package-data/bin/tool.map", "skip");
  const filter = new FileMatcher(join(sandbox, "package-data"), join(sandbox, "out"),
    (value) => value, ["**/*", "!**/*.map"]).createFilter();
  assert.equal(filter(include, statSync(include)), true);
  assert.equal(filter(exclude, statSync(exclude)), false);

  const asar = universal("@electron/asar");
  write("x64/common.txt", "shared");
  write("arm64/common.txt", "shared");
  write("x64/x64-diagnostic.txt", "only x64");
  const x64AsarPath = join(sandbox, "x64.asar");
  const arm64AsarPath = join(sandbox, "arm64.asar");
  const outputAsarPath = join(sandbox, "output.asar");
  await asar.createPackage(join(sandbox, "x64"), x64AsarPath);
  await asar.createPackage(join(sandbox, "arm64"), arm64AsarPath);
  const { mergeASARs } = universal("./dist/cjs/asar-utils.js");
  await assert.rejects(mergeASARs({ x64AsarPath, arm64AsarPath, outputAsarPath, singleArchFiles: "*.node" }),
    /not covered by/);
  await mergeASARs({ x64AsarPath, arm64AsarPath, outputAsarPath, singleArchFiles: "x64-*.txt" });
  assert.equal(asar.extractFile(outputAsarPath, "x64-diagnostic.txt").toString(), "only x64");
  console.log("PASS: Electron packager filters files and universal ASAR enforces its allowlist");

  const Loader = oclif("./lib/config/plugin-loader.js").default;
  const loader = new Loader({});
  const calls = [];
  loader.loadPlugins = (_from, _type, names) => { calls.push(...names); };
  await loader.loadCorePlugins({ rootPlugin: { root: sandbox, pjson: {
    oclif: { plugins: ["@fixture/*"] }, dependencies: { "@fixture/support": "1", unrelated: "1" },
  } } });
  assert.deepEqual(calls, ["@fixture/support"]);
  const source = "export const fixture = 1;";
  const filePath = write("lint/fixture.ts", source);
  write("tsconfig.json", '{"files":["./src/nested/value.ts"]}');
  const parser = root("@typescript-eslint/typescript-estree");
  const project = { tsconfigRootDir: sandbox, filePath, projectService: { allowDefaultProject: ["lint/fixture.*"] } };
  assert.equal(parser.parseAndGenerateServices(source, project).ast.type, "Program");
  const unrelated = write("lint/other.ts", source);
  assert.throws(() => parser.parseAndGenerateServices(source, { ...project, filePath: unrelated }), /allowDefaultProject/);
  console.log("PASS: oclif plugin selection and ESLint default project filtering");
} finally {
  rmSync(sandbox, { force: true, recursive: true });
}
