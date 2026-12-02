#!/usr/bin/env node
import { type JsonRpcNotification, type JsonRpcRequest, type JsonRpcResponse } from "./protocol.js";
export declare class PluginHost {
    private readonly ctx;
    private initialized;
    constructor();
    handleRequest(request: JsonRpcRequest): Promise<JsonRpcResponse>;
    handleNotification(notification: JsonRpcNotification): Promise<void>;
    dispose(): Promise<void>;
}
