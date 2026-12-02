import { createHash } from "node:crypto";
import { describe, expect, test } from "bun:test";
import { makeQrMatrix } from "../src/qr.ts";

describe("Bati QR generator", () => {
  test("matches a standards-based Version 5-L URL matrix", () => {
    const value = `http://192.168.1.23:45821/${"ab".repeat(32)}`;
    const matrix = makeQrMatrix(value);
    const encoded = matrix.map(row => row.map(cell => cell ? "1" : "0").join("")).join("\n");
    const fingerprint = createHash("sha256").update(encoded).digest("hex");

    expect(matrix).toHaveLength(37);
    expect(matrix.every(row => row.length === 37)).toBe(true);
    expect(fingerprint).toBe("fbdd82264ae5d645ced73af38449bb4724c5d9e03e5b42625a2d6b50475d8cfb");
  });

  test("rejects URLs that exceed the QR version capacity", () => {
    expect(() => makeQrMatrix("x".repeat(107))).toThrow("too long");
  });
});
