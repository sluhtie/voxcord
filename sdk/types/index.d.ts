// @voxcord/types — TypeScript definitions for Voxcord Phase 1 Plugin API

export type Capability =
  | "gateway:read"
  | "gateway:modify"
  | "http:intercept"
  | "state:messages"
  | "state:users"
  | "state:guilds"
  | "storage"
  | "theme:override"
  | "ui:slots"
  | "network:external";

export interface PluginSettingSchema {
  type: "boolean" | "string" | "number";
  default: boolean | string | number;
  label?: string;
  description?: string;
}

export interface GatewayAction {
  drop(): void;
  modify(newData: Record<string, unknown>): void;
  replaceWith(newEventName: string, newData: Record<string, unknown>): void;
}

export interface InterceptedHttpRequest {
  method: string;
  host: string;
  path: string;
  headers: Record<string, string>;
  body: string | null;
}

export interface HttpAction {
  drop(): void;
  respond(status: number, body?: string, contentType?: string): void;
  modifyBody(body: string | Record<string, unknown>): void;
}

export interface PluginContext {
  readonly pluginId: string;
  settings: {
    get<T = unknown>(key: string): T;
  };
  logger: {
    info(message: string): void;
    warn(message: string): void;
    error(message: string): void;
  };
  storage: {
    get<T = unknown>(key: string): T | null;
    set(key: string, value: unknown): void;
    delete(key: string): void;
  };
  state: {
    messages: {
      get(channelId: string, messageId: string): Record<string, unknown> | null;
    };
    users: {
      get(userId: string): Record<string, unknown> | null;
    };
    guilds: {
      get(guildId: string): Record<string, unknown> | null;
    };
  };
  gateway: {
    intercept(
      eventName: string,
      handler: (event: Record<string, unknown>, action: GatewayAction) => void
    ): void;
  };
  http: {
    intercept(
      method: string,
      pattern: string,
      handler: (req: InterceptedHttpRequest, action: HttpAction) => void
    ): void;
  };
}

export interface PluginDefinition {
  settings?: Record<string, PluginSettingSchema>;
  start(ctx: PluginContext): void;
  stop?(): void;
}

export declare function definePlugin(def: PluginDefinition): PluginDefinition;
