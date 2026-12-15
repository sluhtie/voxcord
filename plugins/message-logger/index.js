export default definePlugin({
  settings: {
    ignoreBots: {
      type: "boolean",
      default: true,
      label: "Ignore bot messages",
    },
    deletedPrefix: {
      type: "string",
      default: "[Deleted] ",
      label: "Prefix for deleted messages",
    },
  },

  start(ctx) {
    ctx.gateway.intercept("MESSAGE_DELETE", (evt, action) => {
      const cached = ctx.state.messages.get(evt.channel_id, evt.id);
      if (!cached) return;

      if (ctx.settings.get("ignoreBots") && cached.author && cached.author.bot) {
        return;
      }

      const prefix = ctx.settings.get("deletedPrefix") || "[Deleted] ";
      const existingContent = typeof cached.content === "string" ? cached.content : "";
      if (existingContent.startsWith(prefix)) {
        action.drop();
        return;
      }

      action.replaceWith("MESSAGE_UPDATE", {
        ...cached,
        content: prefix + existingContent,
      });
    });

    ctx.gateway.intercept("MESSAGE_DELETE_BULK", (evt, action) => {
      if (!evt || !Array.isArray(evt.ids) || evt.ids.length === 0) return;
      action.drop();
    });

    ctx.logger.info("MessageLogger active");
  },
});
