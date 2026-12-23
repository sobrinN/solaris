import {
  ScopeRasterizerWorkerEngine,
  type ScopeWorkerRequest,
  type ScopeWorkerRenderedResponse,
} from "./scopeRasterizerWorkerCore.ts";

interface DedicatedScopeWorkerGlobal {
  onmessage: ((ev: MessageEvent<ScopeWorkerRequest>) => void) | null;
  postMessage(message: ScopeWorkerRenderedResponse, transfer: Transferable[]): void;
}

const scope = self as unknown as DedicatedScopeWorkerGlobal;
const engine = new ScopeRasterizerWorkerEngine();

scope.onmessage = (ev: MessageEvent<ScopeWorkerRequest>) => {
  const result = engine.handleMessage(ev.data);
  if (result) {
    scope.postMessage(result.response, result.transferables);
  }
};
