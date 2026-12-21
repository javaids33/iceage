/// <reference types="vite/client" />

/** True only in `npm run build:demo` (vite --mode demo); folded away in normal builds. */
declare const __ICEAGE_DEMO__: boolean;
/** Starting theme of demo builds; 'light' so visitors can see the demo easily. */
declare const __ICEAGE_DEMO_THEME__: 'dark' | 'light';
