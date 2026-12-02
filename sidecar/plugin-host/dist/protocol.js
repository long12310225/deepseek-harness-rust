export const PROTOCOL_VERSION = 1;
export const ErrorCodes = {
    parseError: -32700,
    invalidRequest: -32600,
    methodNotFound: -32601,
    invalidParams: -32602,
    internalError: -32603,
};
export function success(id, result) {
    return { jsonrpc: "2.0", id, result };
}
export function failure(id, code, message, data) {
    const error = data === undefined ? { code, message } : { code, message, data };
    return { jsonrpc: "2.0", id, error };
}
//# sourceMappingURL=protocol.js.map