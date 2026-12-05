import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, test } from "bun:test";

function renderPhoneLanguage(search: string) {
  const html = readFileSync(new URL("../src-tauri/src/phone.html", import.meta.url), "utf8");
  const script = html.split("<script>", 2)[1]?.split("</script>", 1)[0];
  if (!script) throw new Error("Phone page localization script was not found.");
  const prefix = script.split("const base=", 1)[0];
  const document = {
    documentElement: { classList: { toggle: () => {} }, dataset: {} } as { lang?: string; dir?: string; classList: { toggle: () => void }; dataset: Record<string, string> },
    title: "",
    cookie: "",
    querySelectorAll: () => [],
    querySelector: () => ({ addEventListener: () => {}, setAttribute: () => {}, content: "", value: "" }),
  };
  const context: Record<string, unknown> = {
    URLSearchParams,
    location: { search },
    document,
    localStorage: { getItem: () => null, setItem: () => {} },
    matchMedia: () => ({ matches: false }),
  };
  runInNewContext(`${prefix}\nglobalThis.phoneWords=phoneWords; globalThis.phoneTranslate=t;`, context);
  return { document, translate: context.phoneTranslate as (key: string) => string };
}

describe("phone page localization", () => {
  test("parses the complete phone page script", () => {
    const html = readFileSync(new URL("../src-tauri/src/phone.html", import.meta.url), "utf8");
    const script = html.split("<script>", 2)[1]?.split("</script>", 1)[0];
    expect(script).toBeTruthy();
    expect(() => new Function(script!)).not.toThrow();
  });

  test("opens the native phone file picker through a label control", () => {
    const html = readFileSync(new URL("../src-tauri/src/phone.html", import.meta.url), "utf8");
    expect(html).toContain('<input id="files" class="file-input" type="file" multiple aria-label="Choose files">');
    expect(html).toContain('<label id="pick" class="primary" for="files" data-i18n="chooseFiles">Choose files</label>');
  });
  test("defaults to Persian and sets RTL layout", () => {
    const { document, translate } = renderPhoneLanguage("");
    expect(document.documentElement.lang).toBe("fa");
    expect(document.documentElement.dir).toBe("rtl");
    expect(translate("chooseFiles")).toBe("انتخاب فایل");
  });

  test("applies Arabic and English from the QR link", () => {
    const arabic = renderPhoneLanguage("?lang=ar");
    expect(arabic.document.documentElement.lang).toBe("ar");
    expect(arabic.document.documentElement.dir).toBe("rtl");
    expect(arabic.translate("chooseFiles")).toBe("اختيار الملفات");

    const english = renderPhoneLanguage("?lang=en");
    expect(english.document.documentElement.lang).toBe("en");
    expect(english.document.documentElement.dir).toBe("ltr");
    expect(english.translate("chooseFiles")).toBe("Choose files");
  });
});
