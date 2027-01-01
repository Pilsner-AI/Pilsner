/* Mac App Store client: run the bundled web workspace without desktop bridges. */
const { lstatSync, mkdirSync, unlinkSync, writeFileSync } = require("node:fs");
const { join } = require("node:path");
const { assets, local, matchesRenderer, scheme } = require("../renderer.cjs");

const policy = [
  "default-src 'none'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "font-src 'self' data:",
  "media-src 'self' blob:",
  "worker-src 'self' blob:",
  "connect-src 'self' ws: wss: https:",
  "base-uri 'none'",
  "frame-ancestors 'none'",
  "form-action 'none'",
].join("; ");

function externalLink(value) {
  try {
    const parsed = new URL(value);
    return parsed.protocol === "https:" && !parsed.username && !parsed.password
      ? parsed.href : null;
  } catch {
    return null;
  }
}

function allowedPermission(permission, url) {
  return permission === "clipboard-sanitized-write" && matchesRenderer(url, local);
}

// This native menu must work even when the workspace cannot draw. No renderer bridge.
const graphicsText = {
  en: {
    failed: "The graphics process stopped unexpectedly. Quit and reopen Pilsner to use software rendering.",
    active: "Software rendering is on",
    keep: "Keep Software Rendering",
    retry: "Try Hardware Acceleration on Next Launch",
    saved: "Quit and reopen Pilsner to try hardware acceleration. This session will keep using software rendering.",
    error: "Pilsner could not save the graphics setting. Check available disk space and try again.",
  },
  ar: {
    failed: "توقفت عملية الرسومات بشكل غير متوقع. أنهِ تطبيق Pilsner وافتحه مجددًا لاستخدام التصيير البرمجي.",
    active: "التصيير البرمجي مفعّل",
    keep: "متابعة استخدام التصيير البرمجي",
    retry: "تجربة تسريع الأجهزة عند التشغيل التالي",
    saved: "أنهِ تطبيق Pilsner وافتحه مجددًا لتجربة تسريع الأجهزة. سيستمر التصيير البرمجي في هذه الجلسة.",
    error: "تعذّر حفظ إعداد الرسومات في Pilsner. تحقّق من المساحة المتاحة على القرص وحاول مجددًا.",
  },
  es: {
    failed: "El proceso gráfico se detuvo de forma inesperada. Sal de Pilsner y vuelve a abrirlo para usar la renderización por software.",
    active: "Renderización por software activada",
    keep: "Mantener la renderización por software",
    retry: "Probar la aceleración por hardware en el próximo inicio",
    saved: "Sal de Pilsner y vuelve a abrirlo para probar la aceleración por hardware. Esta sesión seguirá usando la renderización por software.",
    error: "Pilsner no pudo guardar el ajuste gráfico. Comprueba el espacio disponible en el disco e inténtalo de nuevo.",
  },
  fr: {
    failed: "Le processus graphique s’est arrêté de manière inattendue. Quittez Pilsner et rouvrez-le pour utiliser le rendu logiciel.",
    active: "Rendu logiciel activé",
    keep: "Conserver le rendu logiciel",
    retry: "Essayer l’accélération matérielle au prochain démarrage",
    saved: "Quittez Pilsner et rouvrez-le pour essayer l’accélération matérielle. Le rendu logiciel reste actif pour cette session.",
    error: "Pilsner n’a pas pu enregistrer le réglage graphique. Vérifiez l’espace disque disponible et réessayez.",
  },
  ja: {
    failed: "グラフィックス処理が予期せず停止しました。Pilsner を終了してから開き直すと、ソフトウェアレンダリングに切り替わります。",
    active: "ソフトウェアレンダリングを使用中",
    keep: "ソフトウェアレンダリングを継続",
    retry: "次回起動時にハードウェアアクセラレーションを試す",
    saved: "Pilsner を終了してから開き直すと、ハードウェアアクセラレーションを試せます。このセッションではソフトウェアレンダリングを継続します。",
    error: "グラフィックス設定を保存できませんでした。ディスクの空き容量を確認してからやり直してください。",
  },
  ko: {
    failed: "그래픽 프로세스가 예기치 않게 중지되었습니다. Pilsner를 종료한 후 다시 열면 소프트웨어 렌더링을 사용합니다.",
    active: "소프트웨어 렌더링 사용 중",
    keep: "소프트웨어 렌더링 유지",
    retry: "다음 실행 시 하드웨어 가속 다시 시도",
    saved: "하드웨어 가속을 다시 시도하려면 Pilsner를 종료한 후 다시 여세요. 이번 세션에서는 소프트웨어 렌더링을 계속 사용합니다.",
    error: "그래픽 설정을 저장할 수 없습니다. 디스크 여유 공간을 확인한 후 다시 시도하세요.",
  },
  pt: {
    failed: "O processo gráfico parou inesperadamente. Encerre e abra o Pilsner novamente para usar a renderização por software.",
    active: "Renderização por software ativada",
    keep: "Manter a renderização por software",
    retry: "Testar a aceleração de hardware na próxima inicialização",
    saved: "Encerre e abra o Pilsner novamente para testar a aceleração de hardware. Esta sessão continuará usando a renderização por software.",
    error: "O Pilsner não conseguiu salvar a configuração gráfica. Verifique o espaço disponível em disco e tente novamente.",
  },
  ru: {
    failed: "Графический процесс неожиданно завершился. Завершите работу Pilsner и откройте его снова, чтобы использовать программную отрисовку.",
    active: "Программная отрисовка включена",
    keep: "Оставить программную отрисовку",
    retry: "Повторить попытку аппаратного ускорения при следующем запуске",
    saved: "Завершите работу Pilsner и откройте его снова, чтобы попробовать аппаратное ускорение. В этом сеансе сохранится программная отрисовка.",
    error: "Не удалось сохранить настройки графики. Проверьте свободное место на диске и повторите попытку.",
  },
  zh: {
    failed: "图形进程意外停止。退出并重新打开 Pilsner 即可使用软件渲染。",
    active: "正在使用软件渲染",
    keep: "继续使用软件渲染",
    retry: "下次启动时重试硬件加速",
    saved: "退出并重新打开 Pilsner 即可重试硬件加速。本次会话将继续使用软件渲染。",
    error: "Pilsner 无法保存图形设置。请检查可用磁盘空间后重试。",
  },
};

function graphicsStrings(locales) {
  for (const locale of locales) {
    const tag = locale.toLowerCase().replaceAll("_", "-");
    const [language] = tag.split("-");
    if (language === "zh" && !/^(zh|zh-cn|zh-hans(?:-.+)?)$/.test(tag)) continue;
    if (language === "pt" && tag !== "pt" && tag !== "pt-br") continue;
    if (Object.hasOwn(graphicsText, language)) return graphicsText[language];
  }
  return graphicsText.en;
}

// A zero-byte sentinel is the whole preference. Never store crash or device data.
function graphicsRecovery({ app, Menu, dialog }, profile) {
  const marker = join(profile, "software-rendering-v1");
  const active = new Set();
  let quitting = false;
  let handled = false;
  let software = false;

  function checkMarker() {
    const dir = lstatSync(profile);
    if (!dir.isDirectory() || dir.uid !== process.getuid() || (dir.mode & 0o022)) {
      throw new Error("Unsafe Store profile");
    }
    const file = lstatSync(marker, { throwIfNoEntry: false });
    if (!file) return false;
    if (!file.isFile() || file.size || file.nlink !== 1 || file.uid !== dir.uid || (file.mode & 0o077)) {
      throw new Error("Invalid graphics preference");
    }
    return true;
  }

  try {
    if (checkMarker()) {
      app.disableHardwareAcceleration(); // Electron requires this before app readiness.
      software = true;
    }
  } catch {
    // Missing permissions or an invalid preference must not block ordinary startup.
  }

  function strings() {
    try {
      return graphicsStrings(app.getPreferredSystemLanguages());
    } catch {
      return graphicsText.en;
    }
  }
  async function notify(message, buttons) {
    try {
      const options = buttons ? { buttons, defaultId: 0, cancelId: 0 } : {};
      return await dialog.showMessageBox({ type: "info", message, ...options });
    } catch {
      // A native notification may be unavailable during shutdown.
    }
  }

  app.on("before-quit", event => {
    quitting = true;
    queueMicrotask(() => { if (event?.defaultPrevented) quitting = false; });
  });
  app.on("will-quit", () => { quitting = true; });
  app.on("child-process-gone", (_event, details) => {
    if (software || handled || quitting || details.type !== "GPU" ||
        !["crashed", "abnormal-exit"].includes(details.reason) ||
        !Number.isInteger(details.exitCode) || details.exitCode === 0 ||
        ![...active].some(win => !win.isDestroyed() && !win.webContents.isDestroyed())) return;
    handled = true;
    const text = strings();
    try {
      if (!checkMarker()) writeFileSync(marker, "", { flag: "wx", mode: 0o600 });
      void notify(text.failed);
    } catch {
      void notify(text.error);
    }
  });

  return {
    watch(win) {
      active.add(win);
      win.on("close", event => {
        active.delete(win);
        queueMicrotask(() => { if (event?.defaultPrevented && !win.isDestroyed()) active.add(win); });
      });
      win.on("closed", () => active.delete(win));
    },
    installMenu() {
      if (!software) return;
      const text = strings();
      function retry(item) {
        if (quitting || item?.enabled === false) return;
        try {
          if (checkMarker()) unlinkSync(marker);
          if (item) item.enabled = false;
          void notify(text.saved);
        } catch {
          void notify(text.error);
        }
      }
      try {
        Menu.setApplicationMenu(Menu.buildFromTemplate([
          { role: "appMenu", submenu: [
            { role: "about" }, { type: "separator" }, { label: text.active, enabled: false },
            { id: "retry-hardware-acceleration", label: text.retry, click: retry },
            { type: "separator" }, { role: "services" }, { type: "separator" },
            { role: "hide" }, { role: "hideOthers" }, { role: "unhide" },
            { type: "separator" }, { role: "quit" },
          ] },
          { role: "fileMenu" }, { role: "editMenu" }, { role: "viewMenu" }, { role: "windowMenu" },
        ]));
      } catch {
        // Keep the app usable and the choice reversible if the system menu is unavailable.
        void notify(text.active, [text.keep, text.retry]).then(choice => {
          if (choice?.response === 1) retry();
        });
      }
    },
  };
}

async function start(electron, runtime = process) {
  const { app, BrowserWindow, protocol, session, shell } = electron;
  app.setName("Pilsner");
  // Separate development profile from the full desktop even outside an App Sandbox.
  const profile = join(app.getPath("appData"), "Pilsner Mac");
  mkdirSync(profile, { recursive: true, mode: 0o700 });
  app.setPath("userData", profile);
  const recovery = runtime.platform === "darwin" ? graphicsRecovery(electron, profile) : null;
  protocol.registerSchemesAsPrivileged([{
    scheme, privileges: { standard: true, secure: true, supportFetchAPI: true },
  }]);
  await app.whenReady();
  recovery?.installMenu();
  const clientSession = session.fromPartition("persist:pilsner-mac");
  const respond = await assets(join(runtime.resourcesPath, "app-dist"));
  clientSession.protocol.handle(scheme, async request => {
    const content = await respond(request);
    content.headers.set("content-security-policy", policy);
    return content;
  });
  clientSession.setPermissionCheckHandler((_contents, permission, origin) =>
    allowedPermission(permission, origin));
  clientSession.setPermissionRequestHandler((_contents, permission, respond, details) =>
    respond(allowedPermission(permission, details.requestingUrl)));

  const windows = new Set();
  function open() {
    const win = new BrowserWindow({
      width: 1320, height: 850, minWidth: 420, minHeight: 440,
      title: "Pilsner",
      webPreferences: {
        session: clientSession,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        webSecurity: true,
        webviewTag: false,
      },
    });
    windows.add(win);
    recovery?.watch(win);
    win.on("closed", () => windows.delete(win));
    const view = win.webContents;
    view.setWindowOpenHandler(({ url }) => {
      const external = matchesRenderer(view.getURL(), local) && externalLink(url);
      if (external) void shell.openExternal(external).catch(() => {});
      return { action: "deny" };
    });
    for (const name of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
      view.on(name, (event, legacyUrl) => {
        if (!matchesRenderer(event.url ?? legacyUrl, local)) event.preventDefault();
      });
    }
    view.on("will-attach-webview", event => event.preventDefault());
    void win.loadURL(local.href).catch(error => {
      console.error("Pilsner workspace did not load:", error.message);
      win.close();
    });
  }
  open();
  app.on("activate", () => { if (windows.size === 0) open(); });
}

if (require.main === module) {
  const electron = require("electron");
  void start(electron).catch(error => {
    console.error("Pilsner could not start:", error.message);
    electron.app.exit(1);
  });
}

module.exports = { allowedPermission, externalLink, graphicsStrings, policy, start };
