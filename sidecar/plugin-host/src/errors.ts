/** Coded failures carried into JSON-RPC error frames. */
import { ErrorCodes } from "./protocol.js";

/** A failure with a stable code, rendered as the JSON-RPC `error` member. */
export class RpcError extends Error {
  readonly code: number;
  readonly data: unknown;

  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.name = "RpcError";
    this.code = code;
    this.data = data;
  }
}

/** A request arrived before `initialize` completed. */
export function notInitialized(): RpcError {
  return new RpcError(ErrorCodes.notInitialized, "the plugin host is not initialized");
}

/** A request named a method this protocol revision does not have. */
export function methodNotFound(method: string): RpcError {
  return new RpcError(ErrorCodes.methodNotFound, `unknown method: ${method}`);
}

/** A request's params do not match the method contract. */
export function invalidParams(message: string): RpcError {
  return new RpcError(ErrorCodes.invalidParams, message);
}

/** A capability this revision does not implement, with the reason and owner. */
export function unsupported(capability: string, reason: string, owner: string): RpcError {
  return new RpcError(ErrorCodes.unsupported, `${capability} is not implemented: ${reason}`, { capability, owner });
}
