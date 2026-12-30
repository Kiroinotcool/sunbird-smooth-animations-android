// @description Reimagines Android Discord Phoenix animations with Smooth v0.5.0 spring and easing physics
// @version 0.1.0
// @author smooth-animations
// @platform android-arm64
// @permissions native
// @min-sunbird 2026.12.06.2239

const SO_SHA256 = "369d743ed3eb2317d200becb32c8287f80b55111214f87fab278f46602243b41";
const SO_URL = "https://raw.githubusercontent.com/Kiroinotcool/sunbird-smooth-animations-android/main/dist/369d743ed3eb2317d200becb32c8287f80b55111214f87fab278f46602243b41.so";

let libId = null;
let loading = false;
let unloaded = false;

function pushConfig(overrides) {
  if (unloaded || libId === null || !phoenix.native) return;
  const payload = Object.assign(
    {
      style: settings.style,
      speed: settings.speed,
      smoothSprings: settings.smoothSprings,
      springifyTimed: settings.springifyTimed,
      smoothCurves: settings.smoothCurves,
    },
    overrides || {}
  );
  try {
    const res = phoenix.native.call(libId, "configure", JSON.stringify(payload));
    if (res && res !== "ok") phoenix.log.warn(`smooth-animations-android configure: ${res}`);
  } catch (err) {
    phoenix.log.error(`smooth-animations-android configure error: ${err}`);
  }
}

function isValidHttpsUrl(url) {
  return typeof url === "string" && url.startsWith("https://") && !/["\\\r\n\s]/.test(url);
}

function resolveUrl() {
  const fromSetting = (settings.libraryUrl || "").trim();
  if (fromSetting) return fromSetting;
  return isValidHttpsUrl(SO_URL) ? SO_URL : "";
}

function loadNative(rawUrl, interactive) {
  if (unloaded || libId !== null || loading) return;
  if (!phoenix.native) {
    if (interactive) phoenix.ui.toast("Allow native code permission for this plugin in Sunbird");
    return;
  }
  if (!/^[0-9a-f]{64}$/.test(SO_SHA256)) {
    phoenix.log.warn("smooth-animations-android: SHA-256 placeholder not filled; run install-android.ps1 first");
    return;
  }
  const url = String(rawUrl || "").trim();
  if (!isValidHttpsUrl(url)) {
    if (interactive) phoenix.ui.toast("Enter a valid https:// URL for the .so library first");
    return;
  }

  loading = true;
  phoenix.native
    .load(url, SO_SHA256)
    .then((id) => {
      loading = false;
      if (unloaded) return;
      libId = id;
      pushConfig();
      const info = phoenix.native.call(id, "status");
      if (info) phoenix.log.info(`smooth-animations-android: ${info}`);
      if (interactive) phoenix.ui.toast("Smooth Animations loaded");
    })
    .catch((err) => {
      loading = false;
      if (unloaded) return;
      const msg = String(err);
      phoenix.log.error(`smooth-animations-android failed to load native library: ${msg}`);
      if (!msg.includes("hasn't allowed")) {
        phoenix.ui.toast("Smooth Animations couldn't load on this Discord build");
      }
    });
}

const settings = phoenix.settings.define({
  style: {
    type: "select",
    title: "Motion style",
    description: "Smooth v0.5.0 style: Springy adds subtle life on opens while retreats stay bounce-free; Calm removes all overshoot",
    options: [
      { value: "springy", label: "Springy" },
      { value: "calm", label: "Calm" },
    ],
    default: "springy",
    onChange(v) { pushConfig({ style: v }); },
  },
  speed: {
    type: "select",
    title: "Motion speed",
    description: "Smooth v0.5.0 cadence multiplier across springs, curves, and stagger delays",
    options: [
      { value: "relaxed", label: "Relaxed (0.72x)" },
      { value: "normal", label: "Normal (1.0x)" },
      { value: "snappy", label: "Snappy (1.4x)" },
    ],
    default: "normal",
    onChange(v) { pushConfig({ speed: v }); },
  },
  smoothSprings: {
    type: "switch",
    title: "Smooth spring tuning",
    description: "Remaps Discord's native springs onto Smooth's panel, follow, retreat, bounce, and feedback physics",
    default: true,
    onChange(v) { pushConfig({ smoothSprings: v }); },
  },
  springifyTimed: {
    type: "switch",
    title: "Interruptible spring transitions",
    description: "Upgrades bounded UI transitions (15-600ms) into critically-damped Smooth springs that preserve momentum on interruption",
    default: true,
    onChange(v) { pushConfig({ springifyTimed: v }); },
  },
  smoothCurves: {
    type: "switch",
    title: "Smooth easing curves",
    description: "Upgrades timed UI curves to Smooth's cubic-bezier(0.16, 1.0, 0.3, 1.0) soft-landing curve while leaving linear and stepped curves intact",
    default: true,
    onChange(v) { pushConfig({ smoothCurves: v }); },
  },
  libraryUrl: {
    type: "text",
    title: "Native library HTTPS URL",
    description: "Direct https:// URL to the ARM64 .so file (optional if already baked into the plugin)",
    default: isValidHttpsUrl(SO_URL) ? SO_URL : "",
  },
  loadLibrary: {
    type: "button",
    title: "Load native library",
    description: "Downloads (with SHA-256 verification) and loads the ARM64 .so from the URL above",
    onPress() {
      if (libId !== null) {
        phoenix.ui.toast("Smooth Animations is already loaded");
        return;
      }
      loadNative(resolveUrl(), true);
    },
  },
});

phoenix.onUnload(() => {
  unloaded = true;
  libId = null;
});

if (!phoenix.native) {
  phoenix.log.info("smooth-animations-android: waiting for native code permission in Sunbird");
} else {
  const initialUrl = resolveUrl();
  if (initialUrl) {
    loadNative(initialUrl, false);
  } else {
    phoenix.log.info("smooth-animations-android: set Native library HTTPS URL in plugin settings to load");
  }
}
