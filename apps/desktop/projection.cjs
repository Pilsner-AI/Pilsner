const { join } = require("node:path");
const { matchesRenderer } = require("./renderer.cjs");

const TIMELINE = "pilsner:projection:timeline";
const WORKSPACE = "pilsner:projection:workspace";
const MAX_BYTES = 16 * 1024 * 1024;

function installProjection({ app, ipcMain }) {
  const directory = app.isPackaged
    ? process.resourcesPath
    : join(__dirname, "resources");
  let NativeEngine;
  try {
    ({ NativeEngine } = require(join(directory, "pilsner-client-engine.node")));
  } catch {
    // Source checkouts and older packages may not contain a native addon.
  }
  if (typeof NativeEngine !== "function") return;

  const windows = new WeakMap();
  function call(event, input, project) {
    const { sender, senderFrame } = event;
    const target = windows.get(sender);
    if (
      !target ||
      !senderFrame ||
      sender.mainFrame !== senderFrame ||
      typeof input !== "string" ||
      Buffer.byteLength(input) > MAX_BYTES
    )
      return null;
    try {
      if (!matchesRenderer(senderFrame.url, target.origin)) return null;
      return project(target.engine, input);
    } catch {
      return null;
    }
  }

  ipcMain.handle(TIMELINE, (event, input) =>
    call(event, input, (engine, json) => engine.processTimeline(json))
  );
  ipcMain.on(WORKSPACE, (event, input) => {
    event.returnValue = call(event, input, (engine, json) =>
      engine.processWorkspace(json)
    );
  });
  return (contents, origin) => {
    const reset = () =>
      windows.set(contents, { origin, engine: new NativeEngine() });
    reset();
    contents.on("did-start-navigation", ({ isMainFrame, isSameDocument }) => {
      if (isMainFrame && !isSameDocument) reset();
    });
    contents.once("destroyed", () => windows.delete(contents));
  };
}

module.exports = { installProjection };
