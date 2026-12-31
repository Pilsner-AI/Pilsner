// Exercise the consumers of the scoped archive and tooling matchers without native builds.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync, statSync } from "node:fs";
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
const expo = parent(app, "expo");
const expoModules = parent(root, "expo-module-scripts");
const jestExpo = parent(expoModules, "jest-expo");
const jestConfig = parent(jestExpo, "@expo/config");
const easConfig = parent(eas, "@expo/config");
const expoConfig = parent(expo, "@expo/config");
const legacyMetro = parent(expo, "@expo/metro-config");
const cacheConfig = parent(parent(expo, "@expo/local-build-cache-provider"), "@expo/config");
const additionalConfigs = [jestConfig, easConfig, expoConfig, cacheConfig];
for (const load of [plugins, config, fingerprint, legacyMetro, expoModules, ...additionalConfigs,
  parent(jestConfig, "@expo/config-plugins"), parent(easConfig, "@expo/config-plugins"),
  parent(eas, "@expo/config-plugins")]) {
  checkVersion(load, "glob", "15.0.14");
}
for (const load of [fingerprint, builder, universal, eslint, oclif]) {
  checkVersion(load, "minimatch", "11.0.31");
  checkVersion(parent(load, "minimatch"), "brace-expansion", "5.1.6");
}
checkVersion(config, "sucrase", "3.35.1");
checkVersion(parent(fingerprint, "glob"), "minimatch", "11.0.31");
checkVersion(parent(app, "minimatch"), "brace-expansion", "5.1.6");

const sandbox = mkdtempSync(join(tmpdir(), "pilsner-matchers-"));
function write(name, text) {
  const file = join(sandbox, name);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
  return file;
}
try {
  write("package.json", '{"name":"fixture","version":"1.0.0"}');
  for (const load of [config, ...additionalConfigs]) {
    assert.equal(load("./build/Config.js").getDefaultTarget(sandbox), "managed");
  }
  const android = write("android/app/src/main/java/fixture/MainActivity.kt", "package fixture");
  const ios = write("ios/Fixture/AppDelegate.swift", "// fixture");
  write("android/app/build.gradle", "// fixture");
  write("android/app/src/main/AndroidManifest.xml", "<manifest/>");
  write("ios/Fixture.xcodeproj/project.pbxproj", "// fixture");
  for (const load of [config, ...additionalConfigs]) {
    assert.equal(load("./build/Config.js").getDefaultTarget(sandbox), "bare");
  }
  for (const load of [parent(jestConfig, "@expo/config-plugins"),
    parent(easConfig, "@expo/config-plugins"), parent(eas, "@expo/config-plugins")]) {
    assert.equal(load("./build/android/Paths.js").getProjectFilePath(sandbox, "MainActivity"), android);
  }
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

  const component = write("packages/linked/package.json", '{"name":"fixture-linked"}');
  write("packages/invalid/package.json", "not JSON");
  write("packages/Pods/package.json", '{"name":"fixture-pod"}');
  const { globAllPackageJsonPaths } = legacyMetro("./build/getWatchFolders.js");
  assert.deepEqual(globAllPackageJsonPaths(sandbox, ["packages/*"]), [component]);

  write("expo-module/package.json", '{"name":"expo-fixture","homepage":"https://example.invalid/fixture"}');
  const podspec = write("expo-module/ios/Sandbox/Fixture.podspec", "# fixture");
  const generateReadme = () => execFileSync(process.execPath, [expoModules.resolve("./bin/expo-module-readme")],
    { cwd: join(sandbox, "expo-module"), timeout: 30_000, stdio: "pipe" });
  generateReadme();
  assert.match(readFileSync(join(sandbox, "expo-module", "README.md"), "utf8"), /# expo-fixture/);
  rmSync(podspec);
  assert.throws(generateReadme, /does not define a Podspec/);

  // jest-expo uses this helper to order extensions in its native presets.
  const { getBareExtensions } = jestExpo("@expo/config/paths");
  const iosExtensions = getBareExtensions(["ios"], { isTS: true, isReact: true });
  assert.ok(iosExtensions.includes("ios.tsx"));
  console.log("PASS: Metro workspaces, Expo module README discovery, and Jest Expo config helpers");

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
