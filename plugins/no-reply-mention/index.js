export default definePlugin({
  settings: {
    enabled: {
      type: "boolean",
      default: true,
      label: "Disable reply pings on outgoing replies",
    },
  },

  start(ctx) {
    ctx.http.intercept("POST", "/channels/:id/messages", (req, action) => {
      if (!ctx.settings.get("enabled") || !req.body) return;

      let parsed;
      try {
        parsed = JSON.parse(req.body);
      } catch (_err) {
        return;
      }

      if (!parsed || !parsed.message_reference) return;

      const allowed = parsed.allowed_mentions && typeof parsed.allowed_mentions === "object"
        ? { ...parsed.allowed_mentions }
        : { parse: ["users", "roles", "everyone"] };

      if (allowed.replied_user === false) return;
      allowed.replied_user = false;
      parsed.allowed_mentions = allowed;

      action.modifyBody(parsed);
    });

    ctx.logger.info("NoReplyMention active");
  },
});
