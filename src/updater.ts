import { getVersion } from "@tauri-apps/api/app";
import { openUrl } from "@tauri-apps/plugin-opener";
import { exit, relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { useCallback, useEffect, useRef, useState } from "react";
import { checkPortableUpdate, installPortableUpdate, portableMode, portableUpdaterSupported } from "./api";

const RELEASES_URL = "https://github.com/jinmeng3/EdgeTerm/releases/latest";

export type UpdaterState =
  | { phase: "idle" }
  | { phase: "checking" }
  | { phase: "up-to-date" }
  | {
      phase: "available";
      currentVersion: string;
      version: string;
      body?: string | null;
      date?: string | null;
      signedPortable?: boolean;
    }
  | {
      phase: "downloading";
      version: string;
      downloaded: number;
      total?: number;
    }
  | { phase: "installing"; version: string }
  | { phase: "error"; message: string };

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

export function useUpdater() {
  const [appVersion, setAppVersion] = useState("");
  const [portable, setPortable] = useState(false);
  const [portableUpdater, setPortableUpdater] = useState(false);
  const updaterModeRef = useRef({ portable: false, portableUpdater: false });
  const updaterModeReadyRef = useRef<Promise<void>>(Promise.resolve());
  const [state, setState] = useState<UpdaterState>({ phase: "idle" });
  const updateRef = useRef<Update | null>(null);
  const checkPromiseRef = useRef<Promise<void> | null>(null);
  const showCheckResultRef = useRef(false);

  useEffect(() => {
    void getVersion().then(setAppVersion).catch(console.error);
    const modeReady = Promise.all([portableMode(), portableUpdaterSupported()])
      .then(([isPortable, isPortableUpdaterSupported]) => {
        updaterModeRef.current = {
          portable: isPortable,
          portableUpdater: isPortableUpdaterSupported,
        };
        setPortable(isPortable);
        setPortableUpdater(isPortableUpdaterSupported);
      })
      .catch((error: unknown) => {
        console.error("Could not determine updater mode", error);
        updaterModeRef.current = { portable: true, portableUpdater: false };
        setPortable(true);
        setPortableUpdater(false);
      });
    updaterModeReadyRef.current = modeReady;
  }, []);

  const checkForUpdates = useCallback((showResult = true): Promise<void> => {
    if (showResult) {
      showCheckResultRef.current = true;
      setState({ phase: "checking" });
    }

    if (checkPromiseRef.current) return checkPromiseRef.current;

    const request = (async () => {
      try {
        await updaterModeReadyRef.current;
        const mode = updaterModeRef.current;
        if (mode.portable && mode.portableUpdater) {
          const update = await checkPortableUpdate();
          if (update) {
            setState({ phase: "available", ...update, signedPortable: true });
          } else if (showCheckResultRef.current) {
            setState({ phase: "up-to-date" });
          }
          return;
        }
        const update = await check({ timeout: 20_000 });
        if (update) {
          if (updateRef.current) await updateRef.current.close();
          updateRef.current = update;
          setState({
            phase: "available",
            currentVersion: update.currentVersion,
            version: update.version,
            body: update.body,
            date: update.date,
          });
        } else if (showCheckResultRef.current) {
          setState({ phase: "up-to-date" });
        }
      } catch (error) {
        if (showCheckResultRef.current) {
          setState({ phase: "error", message: errorMessage(error) });
        } else {
          console.warn("Automatic update check failed", error);
        }
      } finally {
        showCheckResultRef.current = false;
        checkPromiseRef.current = null;
      }
    })();

    checkPromiseRef.current = request;
    return request;
  }, []);


  useEffect(() => {
    if (import.meta.env.DEV) return;
    const timer = window.setTimeout(() => {
      void checkForUpdates(false);
    }, 1_500);
    return () => window.clearTimeout(timer);
  }, [checkForUpdates]);

  useEffect(
    () => () => {
      if (updateRef.current) void updateRef.current.close();
    },
    [],
  );

  const dismiss = useCallback(() => {
    if (state.phase === "downloading" || state.phase === "installing") return;
    const update = updateRef.current;
    updateRef.current = null;
    setState({ phase: "idle" });
    if (update) void update.close();
  }, [state.phase]);

  const installUpdate = useCallback(async () => {
    if (portable && portableUpdater && state.phase === "available" && state.signedPortable) {
      let downloaded = 0;
      let total: number | undefined;
      setState({ phase: "downloading", version: state.version, downloaded });
      try {
        await installPortableUpdate(state.version, (progress) => {
          downloaded = progress.downloaded;
          total = progress.contentLength ?? undefined;
          setState({ phase: "downloading", version: state.version, downloaded, total });
        });
        setState({ phase: "installing", version: state.version });
        await exit(0);
      } catch (error) {
        setState({ phase: "error", message: errorMessage(error) });
      }
      return;
    }

    const update = updateRef.current;
    if (portable) {
      try {
        await openUrl(RELEASES_URL);
      } catch (error) {
        setState({ phase: "error", message: errorMessage(error) });
        return;
      }
      updateRef.current = null;
      setState({ phase: "idle" });
      if (update) void update.close().catch(() => undefined);
      return;
    }
    if (!update) return;

    let downloaded = 0;
    let total: number | undefined;
    let lastRenderedAt = 0;
    setState({ phase: "downloading", version: update.version, downloaded, total });

    try {
      await update.downloadAndInstall((event) => {
        if (event.event === "Started") total = event.data.contentLength;
        else if (event.event === "Progress") downloaded += event.data.chunkLength;
        const now = Date.now();
        if (event.event !== "Progress" || now - lastRenderedAt >= 80) {
          lastRenderedAt = now;
          setState({ phase: "downloading", version: update.version, downloaded, total });
        }
      });
      setState({ phase: "installing", version: update.version });
      await relaunch();
    } catch (error) {
      updateRef.current = null;
      await update.close().catch(() => undefined);
      setState({ phase: "error", message: errorMessage(error) });
    }
  }, [portable, portableUpdater, state]);

  return {
    appVersion,
    portable,
    state,
    checkForUpdates,
    dismiss,
    installUpdate,
  };
}
