export default definePlugin({
  settings: {
    nicknamesJson: {
      type: "string",
      default: "{}",
      label: "User ID to local nickname JSON map",
    },
  },

  start(ctx) {
    let map = {};
    try {
      map = JSON.parse(ctx.settings.get("nicknamesJson") || "{}");
    } catch (_err) {
      ctx.logger.warn("Invalid nicknamesJson setting; using empty map");
    }

    ctx.gateway.intercept("MESSAGE_CREATE", (evt, action) => {
      if (!evt || !evt.author || !evt.author.id) return;
      const custom = map[evt.author.id];
      if (!custom) return;

      action.modify({
        ...evt,
        author: {
          ...evt.author,
          global_name: custom,
        },
      });
    });

    ctx.logger.info("LocalNicknames active");
  },
});
