/** True only in `npm run build:play` (vite --mode play); folded away in every other build. */
declare const __ICEAGE_PLAY__: boolean;

/**
 * wasm-bindgen output of `crates/iceage-playground` (`--target web`). Vite aliases this name to
 * `crates/iceage-playground/pkg/web/iceage_playground.js` in play builds only, so normal and
 * demo builds never need the wasm.
 */
declare module 'iceage-playground-wasm' {
  export class IceAgePlayground {
    constructor(scenario: string);
    static fromState(stateJson: string): IceAgePlayground;
    handle(method: string, path: string, body: string, actor: string): string;
    exportState(): string;
    importState(stateJson: string): void;
    reset(scenario: string): string;
    scenario(): string;
    free(): void;
  }
  export default function init(input?: unknown): Promise<unknown>;
}
