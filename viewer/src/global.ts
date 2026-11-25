// The script the template loads (viewer/dist/engine.js): the engine as the AtlasEngine global.
import * as AtlasEngine from './engine';
(globalThis as unknown as { AtlasEngine: typeof AtlasEngine }).AtlasEngine = AtlasEngine;
