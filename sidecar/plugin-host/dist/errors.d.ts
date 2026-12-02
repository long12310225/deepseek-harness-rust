/** A failure with a stable code, rendered as the JSON-RPC `error` member. */
export declare class RpcError extends Error {
    readonly code: number;
    readonly data: unknown;
    constructor(code: number, message: string, data?: unknown);
}
/** A request arrived before `initialize` completed. */
export declare function notInitialized(): RpcError;
/** A request named a method this protocol revision does not have. */
export declare function methodNotFound(method: string): RpcError;
/** A request's params do not match the method contract. */
export declare function invalidParams(message: string): RpcError;
/** A capability this revision does not implement, with the reason and owner. */
export declare function unsupported(capability: string, reason: string, owner: string): RpcError;
