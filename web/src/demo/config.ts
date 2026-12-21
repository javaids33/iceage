import type { DemoConfig } from './transport';
import { setDemoConfig } from './transport';

let loading: Promise<DemoConfig> | null = null;

/**
 * Builds the demo flavour once. Today that is the recorded replay; a playground flavour would
 * build a DemoConfig around its own transport and banner here instead.
 */
export function loadDemo(): Promise<DemoConfig> {
  if (!loading) {
    loading = __ICEAGE_PLAY__
      ? import('../play/playground').then((play) => {
          const c = play.createPlaygroundDemo();
          setDemoConfig(c);
          return c;
        })
      : Promise.all([import('./replay'), import('./tours')]).then(([replay, tours]) => {
          const c: DemoConfig = { ...replay.createReplayDemo(), tours: tours.TOURS };
          setDemoConfig(c);
          return c;
        });
  }
  return loading;
}
