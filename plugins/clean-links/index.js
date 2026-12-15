const TRACKING_PARAMS = new Set([
  "fbclid",
  "gclid",
  "dclid",
  "si",
  "igshid",
  "mc_cid",
  "mc_eid",
  "ref_src",
  "ref_url",
  "yclid",
]);

function cleanUrl(raw) {
  const qIdx = raw.indexOf("?");
  if (qIdx === -1) return raw;

  const hashIdx = raw.indexOf("#", qIdx);
  const base = raw.slice(0, qIdx);
  const query = hashIdx === -1 ? raw.slice(qIdx + 1) : raw.slice(qIdx + 1, hashIdx);
  const hash = hashIdx === -1 ? "" : raw.slice(hashIdx);

  const kept = query
    .split("&")
    .filter(Boolean)
    .filter((pair) => {
      const key = pair.split("=")[0].toLowerCase();
      return !key.startsWith("utm_") && !TRACKING_PARAMS.has(key);
    });

  return kept.length > 0 ? `${base}?${kept.join("&")}${hash}` : `${base}${hash}`;
}

export default definePlugin({
  settings: {
    enabled: {
      type: "boolean",
      default: true,
      label: "Strip tracking parameters from message links",
    },
  },

  start(ctx) {
    function stripLinks(evt, action) {
      if (!ctx.settings.get("enabled") || !evt || typeof evt.content !== "string") {
        return;
      }
      if (!evt.content.includes("http")) return;

      let changed = false;
      const cleaned = evt.content.replace(/https?:\/\/[^\s<>()]+/g, (url) => {
        const next = cleanUrl(url);
        if (next !== url) changed = true;
        return next;
      });

      if (changed) {
        action.modify({ ...evt, content: cleaned });
      }
    }

    ctx.gateway.intercept("MESSAGE_CREATE", stripLinks);
    ctx.gateway.intercept("MESSAGE_UPDATE", stripLinks);

    ctx.logger.info("CleanLinks active");
  },
});
