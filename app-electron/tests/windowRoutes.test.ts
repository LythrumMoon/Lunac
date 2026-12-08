import { describe, expect, it } from "vitest";

import { pluginIdOf, routeWindow } from "../src/renderer/windows/windowRoutes";

describe("windowRoutes", () => {
  it("maps shell and plugin kinds", () => {
    expect(routeWindow("launcher")).toBe("launcher");
    expect(routeWindow("chat")).toBe("chat");
    expect(routeWindow("settings")).toBe("settings");
    expect(routeWindow("pet")).toBe("pet-console");
    expect(routeWindow("pet-console")).toBe("pet-console");
    expect(routeWindow("preview")).toBe("preview");
    expect(routeWindow("music")).toBe("music");
    expect(routeWindow("music-queue")).toBe("music-queue");
    expect(routeWindow("memo")).toBe("memo");
    expect(routeWindow("ocr")).toBe("ocr");
    expect(routeWindow("convert")).toBe("convert");
    expect(routeWindow("proxy")).toBe("proxy");
    expect(routeWindow("tuning")).toBe("tuning");
    expect(routeWindow("market")).toBe("market");
    expect(routeWindow("plugin:music")).toBe("music");
    expect(routeWindow("plugin:memo")).toBe("memo");
    expect(routeWindow("plugin:ocr")).toBe("ocr");
    expect(routeWindow("plugin:convert")).toBe("convert");
    expect(routeWindow("plugin:proxy")).toBe("proxy");
    expect(routeWindow("plugin:tuning")).toBe("tuning");
    expect(routeWindow("plugin:market")).toBe("market");
    expect(routeWindow("plugin:unknown-plugin")).toBe("plugin-console");
    expect(routeWindow("plugin:")).toBeNull();
    expect(routeWindow("bogus")).toBeNull();
  });

  it("strips the plugin prefix for console routing", () => {
    expect(pluginIdOf("plugin:demo")).toBe("demo");
    expect(pluginIdOf("demo")).toBe("demo");
  });
});
