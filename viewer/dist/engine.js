"use strict";
(() => {
  var __defProp = Object.defineProperty;
  var __export = (target, all) => {
    for (var name in all)
      __defProp(target, name, { get: all[name], enumerable: true });
  };

  // src/engine.ts
  var engine_exports = {};
  __export(engine_exports, {
    INDIRECT: () => INDIRECT,
    base64Bytes: () => base64Bytes,
    callersOf: () => callersOf,
    cmdStats: () => cmdStats,
    fnOps: () => fnOps,
    gunzip: () => gunzip,
    helper: () => helper,
    init: () => init,
    kinship: () => kinship,
    layout: () => layout,
    libraryCallers: () => libraryCallers,
    lineDiff: () => lineDiff,
    load: () => load,
    nearestCmd: () => nearestCmd,
    packedEngine: () => packedEngine,
    pageHelper: () => pageHelper,
    pathTo: () => pathTo,
    prepareSearch: () => prepareSearch,
    reachAll: () => reachAll,
    reached: () => reached,
    reachedOf: () => reachedOf,
    reaching: () => reaching,
    repoScene: () => repoScene,
    scene: () => scene,
    search: () => search,
    shortest: () => shortest,
    stats: () => stats,
    summary: () => summary,
    tokens: () => tokens2
  });

  // pkg/atlas_wasm.js
  var import_meta = {};
  var Session = class _Session {
    static __wrap(ptr) {
      const obj = Object.create(_Session.prototype);
      obj.__wbg_ptr = ptr;
      SessionFinalization.register(obj, obj.__wbg_ptr, obj);
      return obj;
    }
    __destroy_into_raw() {
      const ptr = this.__wbg_ptr;
      this.__wbg_ptr = 0;
      SessionFinalization.unregister(this);
      return ptr;
    }
    free() {
      const ptr = this.__destroy_into_raw();
      wasm.__wbg_session_free(ptr, 0);
    }
    /**
     * @param {number} k
     * @param {Uint8Array | number[]} gz
     */
    addCode(k, gz) {
      const val2 = +k;
      const ptr0 = passArray8ToWasm0(gz, wasm.__wbindgen_malloc);
      const len0 = WASM_VECTOR_LEN;
      const ret = wasm.session_addCode(this.__wbg_ptr, val2, ptr0, len0);
      if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
      }
    }
    /**
     * @param {string} key
     * @param {string} id
     * @returns {string}
     */
    callers(key, id) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_callers(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @returns {string}
     */
    commands(key) {
      let deferred3_0;
      let deferred3_1;
      try {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_commands(this.__wbg_ptr, ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
          ptr2 = 0;
          len2 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
      } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
      }
    }
    /**
     * @param {number} base
     * @param {number} head
     * @returns {string}
     */
    diff(base, head) {
      let deferred2_0;
      let deferred2_1;
      try {
        const ret = wasm.session_diff(this.__wbg_ptr, base, head);
        var ptr1 = ret[0];
        var len1 = ret[1];
        if (ret[3]) {
          ptr1 = 0;
          len1 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred2_0 = ptr1;
        deferred2_1 = len1;
        return getStringFromWasm0(ptr1, len1);
      } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} from
     * @returns {string}
     */
    edges(key, from) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(from, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_edges(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {Uint8Array | number[]} gz
     * @returns {Session}
     */
    static fromPackedGz(gz) {
      const ptr0 = passArray8ToWasm0(gz, wasm.__wbindgen_malloc);
      const len0 = WASM_VECTOR_LEN;
      const ret = wasm.session_fromPackedGz(ptr0, len0);
      if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
      }
      return _Session.__wrap(ret[0]);
    }
    /**
     * @param {Uint8Array | number[]} bytes
     * @returns {Session}
     */
    static fromPacked(bytes) {
      const ptr0 = passArray8ToWasm0(bytes, wasm.__wbindgen_malloc);
      const len0 = WASM_VECTOR_LEN;
      const ret = wasm.session_fromPacked(ptr0, len0);
      if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
      }
      return _Session.__wrap(ret[0]);
    }
    /**
     * @param {string} key
     * @param {string} id
     * @returns {string}
     */
    function(key, id) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_function(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @returns {string}
     */
    ids(key) {
      let deferred3_0;
      let deferred3_1;
      try {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_ids(this.__wbg_ptr, ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
          ptr2 = 0;
          len2 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
      } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} id
     * @returns {string}
     */
    kinship(key, id) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_kinship(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} input
     * @returns {string}
     */
    static layout(input) {
      let deferred3_0;
      let deferred3_1;
      try {
        const ptr0 = passStringToWasm0(input, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_layout(ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
          ptr2 = 0;
          len2 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
      } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
      }
    }
    /**
     * @returns {number}
     */
    get length() {
      const ret = wasm.session_length(this.__wbg_ptr);
      return ret >>> 0;
    }
    /**
     * @param {string} key
     * @param {string} id
     * @param {number} limit
     * @returns {string}
     */
    libraryCallers(key, id, limit) {
      let deferred5_0;
      let deferred5_1;
      try {
        const val3 = +limit;
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_libraryCallers(this.__wbg_ptr, ptr0, len0, ptr1, len1, val3);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
          ptr4 = 0;
          len4 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
      } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
      }
    }
    /**
     * @returns {string}
     */
    meta() {
      let deferred1_0;
      let deferred1_1;
      try {
        const ret = wasm.session_meta(this.__wbg_ptr);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
      } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} id
     * @returns {string}
     */
    missingCode(key, id) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_missingCode(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} text
     */
    constructor(text) {
      const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
      const len0 = WASM_VECTOR_LEN;
      const ret = wasm.session_new(ptr0, len0);
      if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
      }
      this.__wbg_ptr = ret[0];
      SessionFinalization.register(this, this.__wbg_ptr, this);
      return this;
    }
    /**
     * @param {string} key
     * @param {string} command
     * @param {string} id
     * @returns {string}
     */
    path(key, command, id) {
      let deferred5_0;
      let deferred5_1;
      try {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(command, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
          ptr2 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len2 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr2) {
            wasm.__wbindgen_free(ptr2, len2 * 1, 1);
          }
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_path(this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
          ptr4 = 0;
          len4 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
      } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {number} n
     * @returns {boolean}
     */
    prepareSearch(key, n) {
      const val2 = +n;
      const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
      const len0 = WASM_VECTOR_LEN;
      const ret = wasm.session_prepareSearch(this.__wbg_ptr, ptr0, len0, val2);
      if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
      }
      return ret[0] !== 0;
    }
    /**
     * @param {string} key
     * @param {string} start
     * @returns {string}
     */
    reachAll(key, start) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(start, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_reachAll(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} ids
     * @returns {string}
     */
    reachedOf(key, ids) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(ids, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_reachedOf(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} id
     * @param {string} entries
     * @returns {string}
     */
    reaching(key, id, entries) {
      let deferred5_0;
      let deferred5_1;
      try {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
          ptr2 = passStringToWasm0(entries, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len2 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr2) {
            wasm.__wbindgen_free(ptr2, len2 * 1, 1);
          }
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_reaching(this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
          ptr4 = 0;
          len4 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
      } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {number} limit
     * @returns {string}
     */
    repoScene(key, limit) {
      let deferred4_0;
      let deferred4_1;
      try {
        const val2 = +limit;
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_repoScene(this.__wbg_ptr, ptr0, len0, val2);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} command
     * @param {number} limit
     * @returns {string}
     */
    scene(key, command, limit) {
      let deferred5_0;
      let deferred5_1;
      try {
        const val3 = +limit;
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(command, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_scene(this.__wbg_ptr, ptr0, len0, ptr1, len1, val3);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
          ptr4 = 0;
          len4 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
      } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} query
     * @returns {string}
     */
    search(key, query) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_search(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @returns {string}
     */
    sources(key) {
      let deferred3_0;
      let deferred3_1;
      try {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_sources(this.__wbg_ptr, ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
          ptr2 = 0;
          len2 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
      } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} positions
     * @returns {string}
     */
    statsOf(key, positions) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(positions, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_statsOf(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {string} key
     * @returns {string}
     */
    stats(key) {
      let deferred3_0;
      let deferred3_1;
      try {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_stats(this.__wbg_ptr, ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
          ptr2 = 0;
          len2 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
      } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} command
     * @param {string} id
     * @returns {string}
     */
    step(key, command, id) {
      let deferred5_0;
      let deferred5_1;
      try {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(command, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
          ptr2 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len2 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr2) {
            wasm.__wbindgen_free(ptr2, len2 * 1, 1);
          }
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_step(this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
          ptr4 = 0;
          len4 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
      } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
      }
    }
    /**
     * @param {string} key
     * @param {string} command
     * @returns {string}
     */
    summary(key, command) {
      let deferred4_0;
      let deferred4_1;
      try {
        let ptr0, len0, ptr1, len1;
        try {
          ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len0 = WASM_VECTOR_LEN;
          ptr1 = passStringToWasm0(command, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
          len1 = WASM_VECTOR_LEN;
        } catch (e) {
          if (ptr1) {
            wasm.__wbindgen_free(ptr1, len1 * 1, 1);
          }
          if (ptr0) {
            wasm.__wbindgen_free(ptr0, len0 * 1, 1);
          }
          throw e;
        }
        const ret = wasm.session_summary(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
          ptr3 = 0;
          len3 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
      } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
      }
    }
    /**
     * @param {number} base
     * @param {number} head
     * @param {string} id
     * @returns {string}
     */
    touched(base, head, id) {
      let deferred5_0;
      let deferred5_1;
      try {
        const val2 = +base;
        const val3 = +head;
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.session_touched(this.__wbg_ptr, val2, val3, ptr0, len0);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
          ptr4 = 0;
          len4 = 0;
          throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
      } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
      }
    }
    /**
     * @returns {string}
     */
    verdicts() {
      let deferred1_0;
      let deferred1_1;
      try {
        const ret = wasm.session_verdicts(this.__wbg_ptr);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
      } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
      }
    }
  };
  if (Symbol.dispose) Session.prototype[Symbol.dispose] = Session.prototype.free;
  function tokens(query) {
    let deferred2_0;
    let deferred2_1;
    try {
      const ptr0 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
      const len0 = WASM_VECTOR_LEN;
      const ret = wasm.tokens(ptr0, len0);
      deferred2_0 = ret[0];
      deferred2_1 = ret[1];
      return getStringFromWasm0(ret[0], ret[1]);
    } finally {
      wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
  }
  function __wbg_get_imports() {
    const import0 = {
      __proto__: null,
      __wbg_Error_208446807d0d1e30: function(arg0, arg1) {
        const ret = Error(getStringFromWasm0(arg0, arg1));
        return ret;
      },
      __wbg___wbindgen_throw_4c88d8bf264fd984: function(arg0, arg1) {
        throw new Error(getStringFromWasm0(arg0, arg1));
      },
      __wbindgen_init_externref_table: function() {
        const table = wasm.__wbindgen_externrefs;
        table.set(0, void 0);
        table.set(1024, void 0);
        table.set(1025, null);
        table.set(1026, true);
        table.set(1027, false);
      }
    };
    return {
      __proto__: null,
      "./atlas_wasm_bg.js": import0
    };
  }
  var SessionFinalization = typeof FinalizationRegistry === "undefined" ? { register: () => {
  }, unregister: () => {
  } } : new FinalizationRegistry((ptr) => wasm.__wbg_session_free(ptr, 1));
  function getStringFromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return decodeText(getUint8ArrayMemory0().subarray(ptr, ptr + len));
  }
  var cachedUint8ArrayMemory0 = null;
  function getUint8ArrayMemory0() {
    if (cachedUint8ArrayMemory0 === null || cachedUint8ArrayMemory0.byteLength === 0) {
      cachedUint8ArrayMemory0 = new Uint8Array(wasm.memory.buffer);
    }
    return cachedUint8ArrayMemory0;
  }
  function passArray8ToWasm0(arg, malloc) {
    const ptr = malloc(arg.length * 1, 1) >>> 0;
    getUint8ArrayMemory0().set(arg, ptr / 1);
    WASM_VECTOR_LEN = arg.length;
    return ptr;
  }
  function passStringToWasm0(arg, malloc, realloc) {
    if (realloc === void 0) {
      const buf = cachedTextEncoder.encode(arg);
      const ptr2 = malloc(buf.length, 1) >>> 0;
      getUint8ArrayMemory0().subarray(ptr2, ptr2 + buf.length).set(buf);
      WASM_VECTOR_LEN = buf.length;
      return ptr2;
    }
    let len = arg.length;
    let ptr = malloc(len, 1) >>> 0;
    const mem = getUint8ArrayMemory0();
    let offset = 0;
    for (; offset < len; offset++) {
      const code = arg.charCodeAt(offset);
      if (code > 127) break;
      mem[ptr + offset] = code;
    }
    if (offset !== len) {
      if (offset !== 0) {
        arg = arg.slice(offset);
      }
      ptr = realloc(ptr, len, len = offset + arg.length * 3, 1) >>> 0;
      const view = getUint8ArrayMemory0().subarray(ptr + offset, ptr + len);
      const ret = cachedTextEncoder.encodeInto(arg, view);
      offset += ret.written;
      ptr = realloc(ptr, len, offset, 1) >>> 0;
    }
    WASM_VECTOR_LEN = offset;
    return ptr;
  }
  function takeFromExternrefTable0(idx) {
    const value = wasm.__wbindgen_externrefs.get(idx);
    wasm.__externref_table_dealloc(idx);
    return value;
  }
  var cachedTextDecoder = new TextDecoder("utf-8", { ignoreBOM: true });
  cachedTextDecoder.decode();
  var MAX_SAFARI_DECODE_BYTES = 2146435072;
  var numBytesDecoded = 0;
  function decodeText(bytes) {
    numBytesDecoded += bytes.length;
    if (numBytesDecoded >= MAX_SAFARI_DECODE_BYTES) {
      cachedTextDecoder = new TextDecoder("utf-8", { ignoreBOM: true });
      cachedTextDecoder.decode();
      numBytesDecoded = bytes.length;
    }
    return cachedTextDecoder.decode(bytes);
  }
  var cachedTextEncoder = new TextEncoder();
  if (!("encodeInto" in cachedTextEncoder)) {
    cachedTextEncoder.encodeInto = function(arg, view) {
      const buf = cachedTextEncoder.encode(arg);
      view.set(buf);
      return {
        read: arg.length,
        written: buf.length
      };
    };
  }
  var WASM_VECTOR_LEN = 0;
  var wasmModule;
  var wasmInstance;
  var wasm;
  function __wbg_finalize_init(instance, module) {
    wasmInstance = instance;
    wasm = instance.exports;
    wasmModule = module;
    cachedUint8ArrayMemory0 = null;
    wasm.__wbindgen_start();
    return wasm;
  }
  async function __wbg_load(module, imports) {
    if (typeof Response === "function" && module instanceof Response) {
      if (!module.ok) {
        throw new Error(`failed to fetch Wasm: ${module.status} ${module.statusText} fetching '${module.url}'`);
      }
      if (typeof WebAssembly.instantiateStreaming === "function") {
        try {
          return await WebAssembly.instantiateStreaming(module, imports);
        } catch (e) {
          const validResponse = expectedResponseType(module.type);
          if (validResponse && module.headers.get("Content-Type") !== "application/wasm") {
            console.warn("`WebAssembly.instantiateStreaming` failed because your server does not serve Wasm with `application/wasm` MIME type. Falling back to `WebAssembly.instantiate` which is slower. Original error:\n", e);
          } else {
            throw e;
          }
        }
      }
      const bytes = await module.arrayBuffer();
      return await WebAssembly.instantiate(bytes, imports);
    } else {
      const instance = await WebAssembly.instantiate(module, imports);
      if (instance instanceof WebAssembly.Instance) {
        return { instance, module };
      } else {
        return instance;
      }
    }
    function expectedResponseType(type) {
      switch (type) {
        case "basic":
        case "cors":
        case "default":
          return true;
      }
      return false;
    }
  }
  var __wbg_init_promise;
  async function __wbg_init(module_or_path) {
    if (wasm !== void 0) return wasm;
    if (__wbg_init_promise === void 0) {
      __wbg_init_promise = __wbg_init_once(module_or_path);
      __wbg_init_promise.catch(() => {
        __wbg_init_promise = void 0;
      });
    }
    return __wbg_init_promise;
  }
  async function __wbg_init_once(module_or_path) {
    if (module_or_path !== void 0) {
      if (Object.getPrototypeOf(module_or_path) === Object.prototype) {
        ({ module_or_path } = module_or_path);
      } else {
        console.warn("using deprecated parameters for the initialization function; pass a single object instead");
      }
    }
    if (module_or_path === void 0) {
      module_or_path = new URL("atlas_wasm_bg.wasm", import_meta.url);
    }
    const imports = __wbg_get_imports();
    if (typeof module_or_path === "string" || typeof Request === "function" && module_or_path instanceof Request || typeof URL === "function" && module_or_path instanceof URL) {
      module_or_path = fetch(module_or_path);
    }
    const { instance, module } = await __wbg_load(await module_or_path, imports);
    return __wbg_finalize_init(instance, module);
  }

  // src/engine.ts
  var INDIRECT = /* @__PURE__ */ new Set(["chan", "spawn", "net"]);
  var toE = (r) => {
    const e = { to: r[0], k: r[1], cond: r[2] || "", via: r[3] || "", conf: r[4] || "" };
    if (r[5]) e.d = r[5];
    if (r[6] !== void 0) e.ctx = r[6];
    return e;
  };
  var toC = (r) => {
    const c = { id: r[0], g: r[1], verb: r[2], label: r[3], root: r[4], desc: r[5] || "", reg: r[6] || "" };
    if (r[7] !== null) c.d = r[7];
    return c;
  };
  function toF(r, bodies) {
    const f = { id: r[0], symbol: r[1] ?? void 0, cr: r[2], name: r[3], file: r[4], line: r[5], sum: r[6] || "", kw: r[7] || [], doc: r[14] || "", lt: r[15] || "" };
    const mod = r[12] === "mod";
    if (r[8] !== null) {
      f.code = r[8];
      if (mod) f.prevCode = r[13] || "";
    } else {
      let got = null;
      const read = () => got || (got = bodies());
      Object.defineProperty(f, "code", { get: () => read()[0], enumerable: true, configurable: true });
      if (mod) Object.defineProperty(f, "prevCode", { get: () => read()[1] || "", enumerable: true, configurable: true });
    }
    Object.assign(f, { hash: r[9] || "", hub: r[10] === null ? "" : "저장소 전체에서 " + r[10] + "곳이 호출", note: r[11] || "" });
    if (r[12] !== null) f.d = r[12];
    return f;
  }
  function lazyMap(fetch2, keys) {
    const seen = /* @__PURE__ */ new Map();
    const get = (k) => {
      if (!seen.has(k)) seen.set(k, fetch2(k));
      return seen.get(k);
    };
    return new Proxy({}, {
      get: (_, k) => typeof k === "string" ? get(k) : void 0,
      has: (_, k) => typeof k === "string" && get(k) !== void 0,
      ownKeys: () => keys(),
      getOwnPropertyDescriptor: (_, k) => {
        const v = typeof k === "string" ? get(k) : void 0;
        return v === void 0 ? void 0 : { value: v, enumerable: true, configurable: true, writable: false };
      },
      set: () => false,
      deleteProperty: () => false
    });
  }
  var withCmdIndex = (s) => Object.assign(s, { CMD: Object.fromEntries(s.CMDS.map((c) => [c.id, c])) });
  var VIEW = /* @__PURE__ */ new WeakMap();
  var SP_CACHE = /* @__PURE__ */ new WeakMap();
  var STATS = /* @__PURE__ */ new WeakMap();
  function viewOf(x) {
    const v = VIEW.get(x);
    if (!v) throw new Error("AtlasEngine: this snapshot was not made by AtlasEngine.load");
    return v;
  }
  function lazyReach(snap, cmdId) {
    const { session, key } = viewOf(snap), seen = /* @__PURE__ */ new Map();
    const get = (id) => {
      let s = seen.get(id);
      if (s === void 0) {
        const r = JSON.parse(session.step(key, cmdId, id));
        s = r && { d: r[0], ind: r[1], prev: r[2], e: r[2] === null || r[3] === null ? null : snap.E[r[2]][r[3]] };
        seen.set(id, s);
      }
      return s || void 0;
    };
    return { has: (id) => !!get(id), get };
  }
  function shortest(snap, cmdId) {
    let m = SP_CACHE.get(snap);
    if (!m) SP_CACHE.set(snap, m = /* @__PURE__ */ new Map());
    let r = m.get(cmdId);
    if (!r) {
      r = lazyReach(snap, cmdId);
      m.set(cmdId, r);
    }
    return r;
  }
  function stats(snap) {
    return cmdStats(snap, snap.CMDS.map((c) => c.id));
  }
  function cmdStats(snap, ids) {
    let m = STATS.get(snap);
    if (!m) STATS.set(snap, m = /* @__PURE__ */ new Map());
    const have = m, want = [...new Set(ids)].filter((id) => !have.has(id) && snap.CMD[id]);
    if (want.length) {
      const { session, key } = viewOf(snap), at = new Map(snap.CMDS.map((c, i) => [c.id, i]));
      const rows = JSON.parse(session.statsOf(key, JSON.stringify(want.map((id) => at.get(id)))));
      want.forEach((id, j) => have.set(id, { n: rows[j][0], far: rows[j][0] ? rows[j][1] : -Infinity }));
    }
    return have;
  }
  var SUMMARY = /* @__PURE__ */ new WeakMap();
  function summary(snap, cmdId) {
    let m = SUMMARY.get(snap);
    if (!m) SUMMARY.set(snap, m = /* @__PURE__ */ new Map());
    let s = m.get(cmdId);
    if (!s) {
      const { session, key } = viewOf(snap);
      s = JSON.parse(session.summary(key, cmdId));
      m.set(cmdId, s);
    }
    return s;
  }
  function reaching(snap, id, entries) {
    const { session, key } = viewOf(snap);
    return JSON.parse(session.reaching(key, id, JSON.stringify(entries)));
  }
  function sceneOf(raw) {
    const j = JSON.parse(raw);
    return {
      nodes: j.nodes.map((n) => ({ kind: n[0], ref: n[1], region: n[2], rank: n[3], count: n[4] || 0 })),
      regions: j.regions.map((r) => ({ kind: r[0], cr: r[1] })),
      edges: j.edges.map((e) => ({ from: e[0], to: e[1], kind: e[2], arc: e[3], count: e[4] })),
      shown: j.shown,
      total: j.total
    };
  }
  function scene(snap, cmdId, limit) {
    const { session, key } = viewOf(snap), raw = session.scene(key, cmdId, limit);
    return raw === "null" ? null : sceneOf(raw);
  }
  function repoScene(snap, limit) {
    const { session, key } = viewOf(snap);
    return sceneOf(session.repoScene(key, limit));
  }
  function layout(nodes, edges, regions) {
    return JSON.parse(Session.layout(JSON.stringify({ nodes, edges, regions })));
  }
  function reachAll(snap, start) {
    const { session, key } = viewOf(snap), r = JSON.parse(session.reachAll(key, start));
    return new Set(r.length ? r : [start]);
  }
  function pathTo(snap, cmdId, id) {
    const { session, key } = viewOf(snap), rows = JSON.parse(session.path(key, cmdId, id));
    return rows && rows.map(([fid, n], i) => ({ id: fid, e: i && n !== null ? snap.E[rows[i - 1][0]][n] : null }));
  }
  function kinship(snap, id) {
    const { session, key } = viewOf(snap), rows = JSON.parse(session.kinship(key, id));
    return rows.map(([at, d, ind, via]) => ({ c: snap.CMDS[at], d, ind, via }));
  }
  var REACHED = /* @__PURE__ */ new WeakMap();
  function reachedOf(snap, ids) {
    let m = REACHED.get(snap);
    if (!m) REACHED.set(snap, m = /* @__PURE__ */ new Map());
    const have = m, want = [...new Set(ids)].filter((id) => !have.has(id));
    if (want.length) {
      const { session, key } = viewOf(snap), r = JSON.parse(session.reachedOf(key, JSON.stringify(want)));
      want.forEach((id, i) => have.set(id, r[i]));
    }
    return ids.map((id) => have.get(id));
  }
  var reached = (snap, id) => reachedOf(snap, [id])[0];
  function libraryCallers(snap, id, limit) {
    const { session, key } = viewOf(snap);
    return JSON.parse(session.libraryCallers(key, id, limit));
  }
  function callersOf(snap, id) {
    const { session, key } = viewOf(snap), rows = JSON.parse(session.callers(key, id));
    return rows.map(([from, n]) => ({ id: from, e: snap.E[from][n] }));
  }
  function nearestCmd(snap, id) {
    const k = kinship(snap, id);
    return k.length ? k[0] : null;
  }
  function tokens2(q) {
    return JSON.parse(tokens(q));
  }
  function prepareSearch(snap, n) {
    const { session, key } = viewOf(snap);
    return session.prepareSearch(key, n);
  }
  function search(snap, q) {
    const { session, key } = viewOf(snap), rows = JSON.parse(session.search(key, q));
    return rows.map(([id, s]) => ({ f: snap.F[id], s }));
  }
  function lineDiff(a, b) {
    const A = a.split("\n"), B = b.split("\n"), n = A.length, m = B.length;
    const L = Array.from({ length: n + 1 }, () => new Array(m + 1).fill(0));
    for (let i2 = n - 1; i2 >= 0; i2--) for (let j2 = m - 1; j2 >= 0; j2--) L[i2][j2] = A[i2] === B[j2] ? L[i2 + 1][j2 + 1] + 1 : Math.max(L[i2 + 1][j2], L[i2][j2 + 1]);
    const out = [];
    let i = 0, j = 0;
    while (i < n && j < m) {
      if (A[i] === B[j]) {
        out.push([" ", A[i], i, j]);
        i++;
        j++;
      } else if (L[i + 1][j] >= L[i][j + 1]) {
        out.push(["-", A[i], i, null]);
        i++;
      } else {
        out.push(["+", B[j], null, j]);
        j++;
      }
    }
    while (i < n) {
      out.push(["-", A[i], i, null]);
      i++;
    }
    while (j < m) {
      out.push(["+", B[j], null, j]);
      j++;
    }
    return out;
  }
  function fnOps(f) {
    return f.d === "mod" ? lineDiff(f.prevCode || "", f.code) : f.code.split("\n").map((l, i) => [f.d === "add" ? "+" : "-", l, i, i]);
  }
  var ready = null;
  var MODULE = null;
  var BYTES = null;
  function init(wasm2) {
    if (ready) return ready;
    if (wasm2 instanceof WebAssembly.Module) MODULE = wasm2;
    else if (typeof wasm2 !== "string" && !(wasm2 instanceof URL)) {
      BYTES = wasm2;
      return ready = WebAssembly.compile(wasm2).then((m) => __wbg_init({ module_or_path: MODULE = m }));
    }
    return ready = __wbg_init({ module_or_path: wasm2 });
  }
  function base64Bytes(raw) {
    const from = Uint8Array.fromBase64;
    if (from) return from(raw);
    const s = atob(raw), b = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i++) b[i] = s.charCodeAt(i);
    return b;
  }
  function gunzip(gz) {
    if (typeof DecompressionStream === "undefined") return Promise.reject(new Error("이 브라우저는 압축 해제(DecompressionStream)를 지원하지 않습니다. 최신 Chrome, Edge, Firefox, Safari로 여세요."));
    const ds = new DecompressionStream("gzip"), wr = ds.writable.getWriter();
    wr.write(gz).catch(() => {
    });
    wr.close().catch(() => {
    });
    return new Response(ds.readable).arrayBuffer();
  }
  var packedEngine = (() => {
    const el = typeof document === "undefined" ? null : document.getElementById("atlas-wasm");
    if (!el || el.dataset.encoding !== "gzip+base64") return null;
    const p = gunzip(base64Bytes((el.textContent || "").trim())).then(init).then(() => void 0);
    p.catch(() => {
    });
    return p;
  })();
  var SCRIPT = (() => {
    const s = typeof document === "undefined" ? null : document.currentScript;
    return !s ? null : s.src ? { url: s.src } : { text: s.textContent || "" };
  })();
  if (typeof importScripts === "function" && typeof document === "undefined") {
    const scope = globalThis;
    let session = null, queue = Promise.resolve();
    scope.postMessage({ id: -1 });
    scope.onmessage = (ev) => {
      const m = ev.data;
      queue = queue.then(async () => {
        if ("wasm" in m) {
          await init(m.wasm);
          session = fromPacked(m);
          return;
        }
        try {
          if (!session) throw new Error("helper: no engine");
          scope.postMessage({ id: m.id, json: session.diff(m.diff[0], m.diff[1]) });
        } catch (err) {
          scope.postMessage({ id: m.id, error: String(err) });
        }
      }, () => {
        if ("id" in m) scope.postMessage({ id: m.id, error: "helper: no engine" });
      });
    };
  }
  function helper() {
    if (!SCRIPT || typeof Worker === "undefined") return null;
    let w, url = null;
    try {
      if ("url" in SCRIPT) w = new Worker(SCRIPT.url);
      else w = new Worker(url = URL.createObjectURL(new Blob([SCRIPT.text], { type: "text/javascript" })));
    } catch {
      return null;
    }
    const asked = /* @__PURE__ */ new Map();
    let next = 0, closed = false, up = false;
    const waiting = [];
    const fail = (why) => {
      for (const [, [, no]] of asked) no(new Error(why));
      asked.clear();
    };
    w.onmessage = (ev) => {
      const a = ev.data;
      if (a.id === -1) {
        up = true;
        waiting.splice(0).forEach((f) => f());
        return;
      }
      const p = asked.get(a.id);
      if (!p) return;
      asked.delete(a.id);
      if (a.json !== void 0) p[0](a.json);
      else p[1](new Error(a.error || "helper"));
    };
    w.onerror = (ev) => {
      ev.preventDefault();
      fail("helper: " + (ev.message || "error"));
    };
    w.onmessageerror = () => fail("helper: message");
    const h = {
      started: (ms) => up || closed ? Promise.resolve() : new Promise((ok) => {
        waiting.push(ok);
        setTimeout(ok, ms);
      }),
      read(src) {
        if (closed || !("packed" in src) || !(MODULE || BYTES)) {
          h.close();
          return false;
        }
        const data = { packed: src.packed, gzip: src.gzip };
        try {
          w.postMessage({ wasm: MODULE, ...data });
          return true;
        } catch {
        }
        try {
          w.postMessage({ wasm: BYTES, ...data });
          return true;
        } catch {
          h.close();
          return false;
        }
      },
      diff(bi, hi) {
        if (closed) return Promise.reject(new Error("helper closed"));
        const id = next++;
        return new Promise((ok, no) => {
          asked.set(id, [ok, no]);
          w.postMessage({ id, diff: [bi, hi] });
        });
      },
      close() {
        if (closed) return;
        closed = true;
        w.terminate();
        if (url) URL.revokeObjectURL(url);
        fail("helper closed");
      }
    };
    return h;
  }
  var pageHelper = packedEngine ? helper() : null;
  var fromPacked = (src) => src.gzip ? Session.fromPackedGz(src.packed) : Session.fromPacked(src.packed);
  function load(src) {
    const session = "packed" in src ? fromPacked(src) : new Session("json" in src ? src.json : JSON.stringify(src));
    const codePart = "packed" in src ? src.code : null;
    const DATA = JSON.parse(session.meta());
    const commitsData = DATA.commits || [];
    function build(key) {
      const bodies = (id) => () => {
        if (codePart) for (const k of JSON.parse(session.missingCode(key, id))) session.addCode(k, codePart(k));
        const r = JSON.parse(session.function(key, id));
        return [r[8] || "", r[13]];
      };
      const F = lazyMap((id) => {
        const r = JSON.parse(session.function(key, id));
        return r ? toF(r, bodies(id)) : void 0;
      }, () => JSON.parse(session.ids(key)));
      const E = lazyMap((from) => {
        const rows = JSON.parse(session.edges(key, from));
        return rows.length ? rows.map(toE) : void 0;
      }, () => JSON.parse(session.sources(key)));
      const CMDS = JSON.parse(session.commands(key)).map(toC);
      const snap = withCmdIndex({ F, E, CMDS });
      VIEW.set(snap, { session, key });
      return snap;
    }
    const crateName = Object.fromEntries(DATA.crates.map((c) => [c.id, c.name]));
    const commits = [Object.assign({}, DATA.base.commit, { when: DATA.base.commit.mergedAt || "", base: true })].concat(commitsData.map((c) => Object.assign({}, c, { when: c.mergedAt || "" })));
    const shaIdx = Object.fromEntries(commits.map((c, i) => [c.sha, i]));
    const toTest = (t) => ({ name: t.name, cr: t.crate, kind: t.kind || "", entry: t.entry || [], since: t.since ? shaIdx[t.since] : 0 });
    const tests = (DATA.tests || []).map(toTest);
    const couplings = (DATA.couplings || []).map((g) => ({ id: g.id, label: g.label, fns: g.functions, note: g.note || "" }));
    const policy = DATA.policy || { fullRunPaths: [] };
    function diff(bi, hi, made = {}) {
      const r = JSON.parse(made.json ?? session.diff(bi, hi));
      const st = {}, n = { add: 0, mod: 0, del: 0 };
      for (const [id, c] of r.changes) {
        st[id] = c;
        n[c]++;
      }
      let U = made.U || null;
      const impact = r.impact.map((x, j) => {
        const best = Object.assign({ c: toC(r.impactCommands[j]) }, { d: x.d, ind: x.ind, via: x.via, kind: x.kind, ids: x.path, edges: r.impactEdges[j].map(toE) });
        if (x.group) best.group = couplings.find((g) => g.id === x.group);
        return best;
      });
      return {
        bi,
        hi,
        get U() {
          return U || (U = merged(bi, hi));
        },
        st,
        n,
        eAdd: r.edges.added.length,
        eDel: r.edges.removed.length,
        cmdNew: r.commandsAdded,
        files: r.files,
        impact,
        tests: r.testIndex.map((t, j) => Object.assign({}, r.testRows?.[j] ? toTest(r.testRows[j]) : tests[t], { reason: r.tests[j].reason })),
        skipped: r.skippedIndex.map((t, j) => Object.assign({}, r.skippedRows?.[j] ? toTest(r.skippedRows[j]) : tests[t], { reason: null })),
        rules: r.rules,
        verdict: r.verdict,
        hubCrates: r.hubCrates,
        packageScope: r.packageScope,
        testCommand: r.testCommand
      };
    }
    const snapshot = (i) => build("s:" + i);
    const merged = (bi, hi) => build("d:" + bi + ":" + hi);
    const verdicts = () => JSON.parse(session.verdicts());
    const touched = (bi, hi, id) => JSON.parse(session.touched(bi, hi, id));
    let base = null;
    return { DATA, crateName, get base() {
      return base || (base = snapshot(0));
    }, commits, tests, couplings, policy, snapshot, diff, merged, verdicts, touched };
  }

  // src/global.ts
  globalThis.AtlasEngine = engine_exports;
})();
