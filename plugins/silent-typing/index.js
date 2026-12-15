export default definePlugin({
  settings: {
    enabled: {
      type: "boolean",
      default: true,
      label: "Suppress typing indicators",
    },
  },

  start(ctx) {
    ctx.http.intercept("POST", "/api/v*/channels/:id/typing", (_req, action) => {
      if (!ctx.settings.get("enabled")) return;
      action.drop();
    });

    ctx.logger.info("SilentTyping active");
  },
});
