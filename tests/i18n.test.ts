import { describe, expect, test } from "bun:test";
import { preferredLanguage, translate } from "../src/ui/i18n";

describe("Bati localization", () => {
  test("uses Persian by default and for unsupported saved languages", () => {
    expect(preferredLanguage(null)).toBe("fa");
    expect(preferredLanguage("fr")).toBe("fa");
  });

  test("restores a supported language", () => {
    expect(preferredLanguage("ar")).toBe("ar");
    expect(preferredLanguage("en")).toBe("en");
  });

  test("provides localized labels for all three languages", () => {
    expect(translate("fa", "startSharing")).toBe("شروع اشتراک‌گذاری");
    expect(translate("ar", "startSharing")).toBe("بدء المشاركة");
    expect(translate("en", "startSharing")).toBe("Start sharing");
  });
});
