export declare const PROTOCOL_VERSION = 1;
export type JsonRpcId = string | number;
export interface JsonRpcRequest {
    jsonrpc: "2.0";
    id: JsonRpcId;
    method: string;
    params?: unknown;
}
export interface JsonRpcNotification {
    jsonrpc: "2.0";
    method: string;
    params?: unknown;
}
export interface JsonRpcSuccess {
    jsonrpc: "2.0";
    id: JsonRpcId;
    result: unknown;
}
export interface JsonRpcFailure {
    jsonrpc: "2.0";
    id: JsonRpcId | null;
    error: {
        code: number;
        message: string;
        data?: unknown;
    };
}
export type JsonRpcResponse = JsonRpcSuccess | JsonRpcFailure;
export declare const ErrorCodes: {
    readonly parseError: -32700;
    readonly invalidRequest: -32600;
    readonly methodNotFound: -32601;
    readonly invalidParams: -32602;
    readonly internalError: -32603;
};
export declare function success(id: JsonRpcId, result: unknown): JsonRpcSuccess;
export declare function failure(id: JsonRpcId | null, code: number, message: string, data?: unknown): JsonRpcFailure;
