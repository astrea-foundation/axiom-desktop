import { EventEmitter } from "node:events";
import { Ajv2020 } from "ajv/dist/2020.js";
import schema from "../../../protocol/axiom-acp-extension/v0.2/schema.json" with { type: "json" };
import type { EventNotification } from "./generated/protocol.js";
import { ProtocolError } from "./errors.js";

const validate = new Ajv2020({ strict: false, validateFormats: false }).compile<EventNotification>({
  $defs: schema.$defs, $ref: "#/$defs/EventNotification",
});

export function validEvent(params: unknown): params is EventNotification {
  return validate(params) && Number.isSafeInteger(params.sequence) && params.runtimeInstanceId.length > 0;
}

/** Keep once semantics and listener order, without forwarding event contents
 * (or arbitrary thrown strings) into diagnostics. */
export class NotificationEmitter extends EventEmitter {
  protected publish(name: string, ...args: unknown[]): void {
    const report = () => {
      if (name !== "listenerFailure") this.publish("listenerFailure", new ProtocolError("ACP " + name + " listener failed"));
    };
    for (const listener of this.rawListeners(name)) {
      try {
        const result: unknown = listener.apply(this, args);
        if (result instanceof Promise) void result.catch(report);
      } catch { report(); }
    }
  }
}
