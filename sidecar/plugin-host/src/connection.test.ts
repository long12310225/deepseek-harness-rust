import assert from "node:assert/strict";
import test from "node:test";

import { requestRejection } from "./connection.js";

test("admits a same-origin loopback request", () => {
  assert.equal(
    requestRejection({
      headers: {
        host: "127.0.0.1:18787",
        origin: "http://127.0.0.1:18787",
      },
    }),
    undefined,
  );
});

test("admits localhost and IPv6 loopback authorities", () => {
  assert.equal(
    requestRejection({
      headers: { host: "localhost:18787", origin: "http://localhost:18787" },
    }),
    undefined,
  );
  assert.equal(
    requestRejection({
      headers: { host: "[::1]:18787", origin: "http://[::1]:18787" },
    }),
    undefined,
  );
});

test("admits in-process requests without a host or origin", () => {
  assert.equal(requestRejection(undefined), undefined);
  assert.equal(requestRejection({ headers: {} }), undefined);
});

test("rejects a cross-origin browser request", () => {
  assert.equal(
    requestRejection({
      headers: {
        host: "127.0.0.1:18787",
        origin: "https://evil.example",
      },
    }),
    403,
  );
});

test("rejects a loopback origin on a different port", () => {
  assert.equal(
    requestRejection({
      headers: {
        host: "127.0.0.1:18787",
        origin: "http://127.0.0.1:18788",
      },
    }),
    403,
  );
});

test("rejects a non-loopback host and a malformed origin", () => {
  assert.equal(requestRejection({ headers: { host: "10.0.0.5:18787" } }), 403);
  assert.equal(
    requestRejection({
      headers: { host: "127.0.0.1:18787", origin: "not a URL" },
    }),
    403,
  );
});

test("honors an explicit trusted host list and header casing", () => {
  assert.equal(
    requestRejection(
      {
        headers: {
          Host: "app.example:443",
          Origin: "https://app.example",
        },
      },
      ["app.example"],
    ),
    undefined,
  );
  assert.equal(
    requestRejection(
      {
        headers: {
          Host: "app.example:443",
          Origin: "https://other.example",
        },
      },
      ["app.example"],
    ),
    403,
  );
});
