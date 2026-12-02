/**
 * Wire contract between the Rust host and the Cordis sidecar.
 *
 * Frames are newline-delimited JSON-RPC 2.0 messages on the sidecar's stdin and
 * stdout. Stdout carries protocol frames only; every diagnostic goes to stderr.
 */
/** Protocol revision implemented by both sides. */
export const PROTOCOL_VERSION = 2;
/**
 * Error codes the Rust host and the sidecar agree on. The first five are the
 * JSON-RPC reserved codes; the rest are application codes shared by both sides
 * so a failure keeps one identity across the wire.
 */
export const ErrorCodes = {
    parseError: -32700,
    invalidRequest: -32600,
    methodNotFound: -32601,
    invalidParams: -32602,
    internalError: -32603,
    notInitialized: -32001,
    alreadyInitialized: -32002,
    profileUnavailable: -32003,
    toolNotFound: -32010,
    toolFailed: -32011,
    unsupported: -32020,
    pluginLoadFailed: -32030,
    installFailed: -32040,
    repairFailed: -32041,
    serviceFailed: -32050,
    commandNotFound: -32060,
    commandFailed: -32061,
};
export function success(id, result) {
    return { jsonrpc: "2.0", id, result };
}
export function failure(id, code, message, data) {
    const error = data === undefined ? { code, message } : { code, message, data };
    return { jsonrpc: "2.0", id, error };
}
export function notification(method, params) {
    return { jsonrpc: "2.0", method, params };
}
export function isRecord(value) {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}
export function isRequest(message) {
    return (isRecord(message) &&
        message.jsonrpc === "2.0" &&
        (typeof message.id === "string" || typeof message.id === "number") &&
        typeof message.method === "string");
}
export function isNotification(message) {
    return (isRecord(message) &&
        message.jsonrpc === "2.0" &&
        message.id === undefined &&
        typeof message.method === "string");
}
//# sourceMappingURL=protocol.js.map