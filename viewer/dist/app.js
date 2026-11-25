"use strict";
(() => {
  // node_modules/solid-js/dist/solid.js
  var sharedConfig = {
    context: void 0,
    registry: void 0,
    effects: void 0,
    done: false,
    getContextId() {
      return getContextId(this.context.count);
    },
    getNextContextId() {
      return getContextId(this.context.count++);
    }
  };
  function getContextId(count) {
    const num = String(count), len = num.length - 1;
    return sharedConfig.context.id + (len ? String.fromCharCode(96 + len) : "") + num;
  }
  function setHydrateContext(context) {
    sharedConfig.context = context;
  }
  function nextHydrateContext() {
    return {
      ...sharedConfig.context,
      id: sharedConfig.getNextContextId(),
      count: 0
    };
  }
  var IS_DEV = false;
  var equalFn = (a, b) => a === b;
  var $TRACK = /* @__PURE__ */ Symbol("solid-track");
  var signalOptions = {
    equals: equalFn
  };
  var ERROR = null;
  var runEffects = runQueue;
  var STALE = 1;
  var PENDING = 2;
  var UNOWNED = {
    owned: null,
    cleanups: null,
    context: null,
    owner: null
  };
  var Owner = null;
  var Transition = null;
  var Scheduler = null;
  var ExternalSourceConfig = null;
  var Listener = null;
  var Updates = null;
  var Effects = null;
  var ExecCount = 0;
  function createRoot(fn, detachedOwner) {
    const listener = Listener, owner = Owner, unowned = fn.length === 0, current = detachedOwner === void 0 ? owner : detachedOwner, root = unowned ? UNOWNED : {
      owned: null,
      cleanups: null,
      context: current ? current.context : null,
      owner: current
    }, updateFn = unowned ? fn : () => fn(createDisposer(root));
    Owner = root;
    Listener = null;
    try {
      return runUpdates(updateFn, true);
    } finally {
      Listener = listener;
      Owner = owner;
    }
  }
  function createDisposer(root) {
    return () => untrack(() => cleanNode(root));
  }
  function createSignal(value, options) {
    options = options ? Object.assign({}, signalOptions, options) : signalOptions;
    const s = {
      value,
      observers: null,
      observerSlots: null,
      comparator: options.equals || void 0
    };
    const setter = (value2) => {
      if (typeof value2 === "function") {
        if (Transition && Transition.running && Transition.sources.has(s)) value2 = value2(s.tValue);
        else value2 = value2(s.value);
      }
      return writeSignal(s, value2);
    };
    return [readSignal.bind(s), setter];
  }
  function createRenderEffect(fn, value, options) {
    const c = createComputation(fn, value, false, STALE);
    if (Scheduler && Transition && Transition.running) Updates.push(c);
    else updateComputation(c);
  }
  function createEffect(fn, value, options) {
    runEffects = runUserEffects;
    const c = createComputation(fn, value, false, STALE), s = SuspenseContext && useContext(SuspenseContext);
    if (s) c.suspense = s;
    if (!options || !options.render) c.user = true;
    Effects ? Effects.push(c) : updateComputation(c);
  }
  function createMemo(fn, value, options) {
    options = options ? Object.assign({}, signalOptions, options) : signalOptions;
    const c = createComputation(fn, value, true, 0);
    c.observers = null;
    c.observerSlots = null;
    c.comparator = options.equals || void 0;
    if (Scheduler && Transition && Transition.running) {
      c.tState = STALE;
      Updates.push(c);
    } else updateComputation(c);
    return readSignal.bind(c);
  }
  function batch(fn) {
    return runUpdates(fn, false);
  }
  function untrack(fn) {
    if (!ExternalSourceConfig && Listener === null) return fn();
    const listener = Listener;
    Listener = null;
    try {
      if (ExternalSourceConfig) return ExternalSourceConfig.untrack(fn);
      return fn();
    } finally {
      Listener = listener;
    }
  }
  function onCleanup(fn) {
    if (Owner === null) ;
    else if (Owner.cleanups === null) Owner.cleanups = [fn];
    else Owner.cleanups.push(fn);
    return fn;
  }
  function startTransition(fn) {
    if (Transition && Transition.running) {
      fn();
      return Transition.done;
    }
    const l = Listener;
    const o = Owner;
    return Promise.resolve().then(() => {
      Listener = l;
      Owner = o;
      let t;
      if (Scheduler || SuspenseContext) {
        t = Transition || (Transition = {
          sources: /* @__PURE__ */ new Set(),
          effects: [],
          promises: /* @__PURE__ */ new Set(),
          disposed: /* @__PURE__ */ new Set(),
          queue: /* @__PURE__ */ new Set(),
          running: true
        });
        t.done || (t.done = new Promise((res) => t.resolve = res));
        t.running = true;
      }
      runUpdates(fn, false);
      Listener = Owner = null;
      return t ? t.done : void 0;
    });
  }
  var [transPending, setTransPending] = /* @__PURE__ */ createSignal(false);
  function useContext(context) {
    let value;
    return Owner && Owner.context && (value = Owner.context[context.id]) !== void 0 ? value : context.defaultValue;
  }
  var SuspenseContext;
  function repairObserverSlots(source) {
    source.observerSlots = source.observers.map((observer, slot) => {
      const sources = observer.sources;
      if (!sources) return -1;
      for (let i = sources.length - 1; i >= 0; i--) {
        if (sources[i] === source && observer.sourceSlots && observer.sourceSlots[i] === slot) return i;
      }
      return sources.lastIndexOf(source);
    });
  }
  function readSignal() {
    const runningTransition = Transition && Transition.running;
    if (this.sources && (runningTransition ? this.tState : this.state)) {
      if ((runningTransition ? this.tState : this.state) === STALE) updateComputation(this);
      else {
        const updates = Updates;
        Updates = null;
        runUpdates(() => lookUpstream(this), false);
        Updates = updates;
      }
    }
    if (Listener) {
      const observers = this.observers;
      if (!observers || observers[observers.length - 1] !== Listener) {
        const sSlot = observers ? observers.length : 0;
        if (!Listener.sources) {
          const sources = [this];
          const sourceSlots = [sSlot];
          Listener.sources = sources;
          Listener.sourceSlots = sourceSlots;
        } else {
          Listener.sources.push(this);
          Listener.sourceSlots.push(sSlot);
        }
        if (!observers) {
          const newObservers = [Listener];
          const newObserverSlots = [Listener.sources.length - 1];
          this.observers = newObservers;
          this.observerSlots = newObserverSlots;
        } else {
          if (!this.observerSlots || this.observerSlots.length !== observers.length) repairObserverSlots(this);
          observers.push(Listener);
          this.observerSlots.push(Listener.sources.length - 1);
        }
      }
    }
    if (runningTransition && Transition.sources.has(this)) return this.tValue;
    return this.value;
  }
  function writeSignal(node, value, isComp) {
    let current = Transition && Transition.running && Transition.sources.has(node) ? node.tValue : node.value;
    if (!node.comparator || !node.comparator(current, value)) {
      if (Transition) {
        const TransitionRunning = Transition.running;
        if (TransitionRunning || !isComp && Transition.sources.has(node)) {
          Transition.sources.add(node);
          node.tValue = value;
        }
        if (!TransitionRunning) node.value = value;
      } else node.value = value;
      if (node.observers && node.observers.length) {
        runUpdates(() => {
          for (let i = 0; i < node.observers.length; i += 1) {
            const o = node.observers[i];
            const TransitionRunning = Transition && Transition.running;
            if (TransitionRunning && Transition.disposed.has(o)) continue;
            if (TransitionRunning ? !o.tState : !o.state) {
              if (o.pure) Updates.push(o);
              else Effects.push(o);
              if (o.observers) markDownstream(o);
            }
            if (!TransitionRunning) o.state = STALE;
            else o.tState = STALE;
          }
          if (Updates.length > 1e6) {
            Updates = [];
            if (IS_DEV) ;
            throw new Error();
          }
        }, false);
      }
    }
    return value;
  }
  function updateComputation(node) {
    if (!node.fn) return;
    cleanNode(node, true);
    const time = ExecCount;
    runComputation(node, Transition && Transition.running && Transition.sources.has(node) ? node.tValue : node.value, time);
    if (Transition && !Transition.running && Transition.sources.has(node)) {
      queueMicrotask(() => {
        runUpdates(() => {
          Transition && (Transition.running = true);
          Listener = Owner = node;
          runComputation(node, node.tValue, time);
          Listener = Owner = null;
        }, false);
      });
    }
  }
  function runComputation(node, value, time) {
    let nextValue;
    const owner = Owner, listener = Listener;
    Listener = Owner = node;
    try {
      nextValue = node.fn(value);
    } catch (err) {
      if (node.pure) {
        if (Transition && Transition.running) {
          node.tState = STALE;
          node.tOwned && node.tOwned.forEach((n) => cleanNode(n));
          node.tOwned = void 0;
        } else {
          node.state = STALE;
          node.owned && node.owned.forEach((n) => cleanNode(n));
          node.owned = null;
        }
      }
      node.updatedAt = time + 1;
      return handleError(err);
    } finally {
      Listener = listener;
      Owner = owner;
    }
    if (!node.updatedAt || node.updatedAt <= time) {
      if (node.updatedAt != null && "observers" in node) {
        writeSignal(node, nextValue, true);
      } else if (Transition && Transition.running && node.pure) {
        if (!Transition.sources.has(node)) node.value = nextValue;
        Transition.sources.add(node);
        node.tValue = nextValue;
      } else node.value = nextValue;
      node.updatedAt = time;
    }
  }
  function createComputation(fn, init, pure, state = STALE, options) {
    const c = {
      fn,
      state,
      updatedAt: null,
      owned: null,
      sources: null,
      sourceSlots: null,
      cleanups: null,
      value: init,
      owner: Owner,
      context: Owner ? Owner.context : null,
      pure
    };
    if (Transition && Transition.running) {
      c.state = 0;
      c.tState = state;
    }
    if (Owner === null) ;
    else if (Owner !== UNOWNED) {
      if (Transition && Transition.running && Owner.pure) {
        if (!Owner.tOwned) Owner.tOwned = [c];
        else Owner.tOwned.push(c);
      } else {
        if (!Owner.owned) Owner.owned = [c];
        else Owner.owned.push(c);
      }
    }
    if (ExternalSourceConfig && c.fn) {
      const sourceFn = c.fn;
      const [track, trigger] = createSignal(void 0, {
        equals: false
      });
      const ordinary = ExternalSourceConfig.factory(sourceFn, trigger);
      onCleanup(() => ordinary.dispose());
      let inTransition;
      let trackedOrdinary = false;
      const triggerInTransition = () => startTransition(trigger).then(() => {
        if (inTransition) {
          inTransition.dispose();
          inTransition = void 0;
          if (!trackedOrdinary) trigger();
        }
      });
      c.fn = (x) => {
        track();
        if (Transition && Transition.running) {
          if (!inTransition) inTransition = ExternalSourceConfig.factory(sourceFn, triggerInTransition);
          return inTransition.track(x);
        }
        trackedOrdinary = true;
        return ordinary.track(x);
      };
    }
    return c;
  }
  function runTop(node) {
    const runningTransition = Transition && Transition.running;
    if ((runningTransition ? node.tState : node.state) === 0) return;
    if ((runningTransition ? node.tState : node.state) === PENDING) return lookUpstream(node);
    if (node.suspense && untrack(node.suspense.inFallback)) return node.suspense.effects.push(node);
    const ancestors = [node];
    while ((node = node.owner) && (!node.updatedAt || node.updatedAt < ExecCount)) {
      if (runningTransition && Transition.disposed.has(node)) return;
      if (runningTransition ? node.tState : node.state) ancestors.push(node);
    }
    for (let i = ancestors.length - 1; i >= 0; i--) {
      node = ancestors[i];
      if (runningTransition) {
        let top = node, prev = ancestors[i + 1];
        while ((top = top.owner) && top !== prev) {
          if (Transition.disposed.has(top)) return;
        }
      }
      if ((runningTransition ? node.tState : node.state) === STALE) {
        updateComputation(node);
      } else if ((runningTransition ? node.tState : node.state) === PENDING) {
        const updates = Updates;
        Updates = null;
        runUpdates(() => lookUpstream(node, ancestors[0]), false);
        Updates = updates;
      }
    }
  }
  function runUpdates(fn, init) {
    if (Updates) return fn();
    let wait = false;
    if (!init) Updates = [];
    if (Effects) wait = true;
    else Effects = [];
    ExecCount++;
    try {
      const res = fn();
      completeUpdates(wait);
      return res;
    } catch (err) {
      if (!wait) Effects = null;
      Updates = null;
      handleError(err);
    }
  }
  function completeUpdates(wait) {
    if (Updates) {
      if (Scheduler && Transition && Transition.running) scheduleQueue(Updates);
      else runQueue(Updates);
      Updates = null;
    }
    if (wait) return;
    let res;
    if (Transition) {
      if (!Transition.promises.size && !Transition.queue.size) {
        const sources = Transition.sources;
        const disposed = Transition.disposed;
        Effects.push.apply(Effects, Transition.effects);
        res = Transition.resolve;
        for (const e2 of Effects) {
          "tState" in e2 && (e2.state = e2.tState);
          delete e2.tState;
        }
        Transition = null;
        runUpdates(() => {
          for (const d of disposed) cleanNode(d);
          for (const v of sources) {
            v.value = v.tValue;
            if (v.owned) {
              for (let i = 0, len = v.owned.length; i < len; i++) cleanNode(v.owned[i]);
            }
            if (v.tOwned) v.owned = v.tOwned;
            delete v.tValue;
            delete v.tOwned;
            v.tState = 0;
          }
          setTransPending(false);
        }, false);
      } else if (Transition.running) {
        Transition.running = false;
        Transition.effects.push.apply(Transition.effects, Effects);
        Effects = null;
        setTransPending(true);
        return;
      }
    }
    const e = Effects;
    Effects = null;
    if (e.length) runUpdates(() => runEffects(e), false);
    if (res) res();
  }
  function runQueue(queue) {
    for (let i = 0; i < queue.length; i++) runTop(queue[i]);
  }
  function scheduleQueue(queue) {
    for (let i = 0; i < queue.length; i++) {
      const item = queue[i];
      const tasks = Transition.queue;
      if (!tasks.has(item)) {
        tasks.add(item);
        Scheduler(() => {
          tasks.delete(item);
          runUpdates(() => {
            Transition.running = true;
            runTop(item);
          }, false);
          Transition && (Transition.running = false);
        });
      }
    }
  }
  function runUserEffects(queue) {
    let i, userLength = 0;
    for (i = 0; i < queue.length; i++) {
      const e = queue[i];
      if (!e.user) runTop(e);
      else queue[userLength++] = e;
    }
    if (sharedConfig.context) {
      if (sharedConfig.count) {
        sharedConfig.effects || (sharedConfig.effects = []);
        sharedConfig.effects.push(...queue.slice(0, userLength));
        return;
      }
      setHydrateContext();
    }
    if (sharedConfig.effects && (sharedConfig.done || !sharedConfig.count)) {
      queue = [...sharedConfig.effects, ...queue];
      userLength += sharedConfig.effects.length;
      delete sharedConfig.effects;
    }
    for (i = 0; i < userLength; i++) runTop(queue[i]);
  }
  function lookUpstream(node, ignore) {
    const runningTransition = Transition && Transition.running;
    if (runningTransition) node.tState = 0;
    else node.state = 0;
    for (let i = 0; i < node.sources.length; i += 1) {
      const source = node.sources[i];
      if (source.sources) {
        const state = runningTransition ? source.tState : source.state;
        if (state === STALE) {
          if (source !== ignore && (!source.updatedAt || source.updatedAt < ExecCount)) runTop(source);
        } else if (state === PENDING) lookUpstream(source, ignore);
      }
    }
  }
  function markDownstream(node) {
    const runningTransition = Transition && Transition.running;
    for (let i = 0; i < node.observers.length; i += 1) {
      const o = node.observers[i];
      if (runningTransition ? !o.tState : !o.state) {
        if (runningTransition) o.tState = PENDING;
        else o.state = PENDING;
        if (o.pure) Updates.push(o);
        else Effects.push(o);
        o.observers && markDownstream(o);
      }
    }
  }
  function releaseTransitionSource(node) {
    if (Transition && Transition.sources.has(node)) {
      Transition.sources.delete(node);
      delete node.tValue;
    }
  }
  function cleanNode(node, recompute) {
    let i;
    if (node.sources) {
      while (node.sources.length) {
        const source = node.sources.pop(), index = node.sourceSlots.pop(), obs = source.observers;
        if (obs && obs.length) {
          if (!source.observerSlots || source.observerSlots.length !== obs.length) repairObserverSlots(source);
          const n = obs.pop(), s = source.observerSlots.pop();
          if (index < obs.length) {
            n.sourceSlots[s] = index;
            obs[index] = n;
            source.observerSlots[index] = s;
          }
        }
        if (!recompute && (!obs || !obs.length) && Transition) releaseTransitionSource(source);
      }
    }
    if (node.tOwned) {
      for (i = node.tOwned.length - 1; i >= 0; i--) cleanNode(node.tOwned[i]);
      delete node.tOwned;
    }
    if (Transition && Transition.running && node.pure) {
      reset(node, true);
    } else if (node.owned) {
      for (i = node.owned.length - 1; i >= 0; i--) cleanNode(node.owned[i]);
      node.owned = null;
    }
    if (!recompute) releaseTransitionSource(node);
    if (node.cleanups) {
      for (i = node.cleanups.length - 1; i >= 0; i--) node.cleanups[i]();
      node.cleanups = null;
    }
    if (Transition && Transition.running) node.tState = 0;
    else node.state = 0;
  }
  function reset(node, top) {
    if (!top) {
      node.tState = 0;
      Transition.disposed.add(node);
      releaseTransitionSource(node);
    }
    if (node.owned) {
      for (let i = 0; i < node.owned.length; i++) reset(node.owned[i]);
    }
  }
  function castError(err) {
    if (err instanceof Error) return err;
    return new Error(typeof err === "string" ? err : "Unknown error", {
      cause: err
    });
  }
  function runErrors(err, fns, owner) {
    try {
      for (const f of fns) f(err);
    } catch (e) {
      handleError(e, owner && owner.owner || null);
    }
  }
  function handleError(err, owner = Owner) {
    const fns = ERROR && owner && owner.context && owner.context[ERROR];
    const error = castError(err);
    if (!fns) throw error;
    if (Effects) Effects.push({
      fn() {
        runErrors(error, fns, owner);
      },
      state: STALE
    });
    else runErrors(error, fns, owner);
  }
  var FALLBACK = /* @__PURE__ */ Symbol("fallback");
  function dispose(d) {
    for (let i = 0; i < d.length; i++) d[i]();
  }
  function mapArray(list, mapFn, options = {}) {
    let items = [], mapped = [], disposers = [], len = 0, indexes = mapFn.length > 1 ? [] : null;
    onCleanup(() => dispose(disposers));
    return () => {
      let newItems = list() || [], newLen = newItems.length, i, j;
      newItems[$TRACK];
      return untrack(() => {
        let newIndices, newIndicesNext, temp, tempdisposers, tempIndexes, start, end, newEnd, item;
        if (newLen === 0) {
          if (len !== 0) {
            dispose(disposers);
            disposers = [];
            items = [];
            mapped = [];
            len = 0;
            indexes && (indexes = []);
          }
          if (options.fallback) {
            items = [FALLBACK];
            mapped[0] = createRoot((disposer) => {
              disposers[0] = disposer;
              return options.fallback();
            });
            len = 1;
          }
        } else if (len === 0) {
          mapped = new Array(newLen);
          for (j = 0; j < newLen; j++) {
            items[j] = newItems[j];
            mapped[j] = createRoot(mapper);
          }
          len = newLen;
        } else {
          temp = new Array(newLen);
          tempdisposers = new Array(newLen);
          indexes && (tempIndexes = new Array(newLen));
          for (start = 0, end = Math.min(len, newLen); start < end && items[start] === newItems[start]; start++) ;
          for (end = len - 1, newEnd = newLen - 1; end >= start && newEnd >= start && items[end] === newItems[newEnd]; end--, newEnd--) {
            temp[newEnd] = mapped[end];
            tempdisposers[newEnd] = disposers[end];
            indexes && (tempIndexes[newEnd] = indexes[end]);
          }
          newIndices = /* @__PURE__ */ new Map();
          newIndicesNext = new Array(newEnd + 1);
          for (j = newEnd; j >= start; j--) {
            item = newItems[j];
            i = newIndices.get(item);
            newIndicesNext[j] = i === void 0 ? -1 : i;
            newIndices.set(item, j);
          }
          for (i = start; i <= end; i++) {
            item = items[i];
            j = newIndices.get(item);
            if (j !== void 0 && j !== -1) {
              temp[j] = mapped[i];
              tempdisposers[j] = disposers[i];
              indexes && (tempIndexes[j] = indexes[i]);
              j = newIndicesNext[j];
              newIndices.set(item, j);
            } else disposers[i]();
          }
          for (j = start; j < newLen; j++) {
            if (j in temp) {
              mapped[j] = temp[j];
              disposers[j] = tempdisposers[j];
              if (indexes) {
                indexes[j] = tempIndexes[j];
                indexes[j](j);
              }
            } else mapped[j] = createRoot(mapper);
          }
          mapped = mapped.slice(0, len = newLen);
          items = newItems.slice(0);
        }
        return mapped;
      });
      function mapper(disposer) {
        disposers[j] = disposer;
        if (indexes) {
          const [s, set] = createSignal(j);
          indexes[j] = set;
          return mapFn(newItems[j], s);
        }
        return mapFn(newItems[j]);
      }
    };
  }
  var hydrationEnabled = false;
  function createComponent(Comp, props) {
    if (hydrationEnabled) {
      if (sharedConfig.context) {
        const c = sharedConfig.context;
        setHydrateContext(nextHydrateContext());
        const r = untrack(() => Comp(props || {}));
        setHydrateContext(c);
        return r;
      }
    }
    return untrack(() => Comp(props || {}));
  }
  function For(props) {
    const fallback = "fallback" in props && {
      fallback: () => props.fallback
    };
    return createMemo(mapArray(() => props.each, props.children, fallback || void 0));
  }

  // node_modules/solid-js/web/dist/web.js
  var booleans = [
    "allowfullscreen",
    "async",
    "alpha",
    "autofocus",
    "autoplay",
    "checked",
    "controls",
    "default",
    "disabled",
    "formnovalidate",
    "hidden",
    "indeterminate",
    "inert",
    "ismap",
    "loop",
    "multiple",
    "muted",
    "nomodule",
    "novalidate",
    "open",
    "playsinline",
    "readonly",
    "required",
    "reversed",
    "seamless",
    "selected",
    "adauctionheaders",
    "browsingtopics",
    "credentialless",
    "defaultchecked",
    "defaultmuted",
    "defaultselected",
    "defer",
    "disablepictureinpicture",
    "disableremoteplayback",
    "preservespitch",
    "shadowrootclonable",
    "shadowrootcustomelementregistry",
    "shadowrootdelegatesfocus",
    "shadowrootserializable",
    "sharedstoragewritable"
  ];
  var Properties = /* @__PURE__ */ new Set([
    "className",
    "value",
    "readOnly",
    "noValidate",
    "formNoValidate",
    "isMap",
    "noModule",
    "playsInline",
    "adAuctionHeaders",
    "allowFullscreen",
    "browsingTopics",
    "defaultChecked",
    "defaultMuted",
    "defaultSelected",
    "disablePictureInPicture",
    "disableRemotePlayback",
    "preservesPitch",
    "shadowRootClonable",
    "shadowRootCustomElementRegistry",
    "shadowRootDelegatesFocus",
    "shadowRootSerializable",
    "sharedStorageWritable",
    ...booleans
  ]);
  var memo = (fn) => createMemo(() => fn());
  function reconcileArrays(parentNode, a, b) {
    let bLength = b.length, aEnd = a.length, bEnd = bLength, aStart = 0, bStart = 0, after = a[aEnd - 1].nextSibling, map = null;
    while (aStart < aEnd || bStart < bEnd) {
      if (a[aStart] === b[bStart]) {
        aStart++;
        bStart++;
        continue;
      }
      while (a[aEnd - 1] === b[bEnd - 1]) {
        aEnd--;
        bEnd--;
      }
      if (aEnd === aStart) {
        const node = bEnd < bLength ? bStart ? b[bStart - 1].nextSibling : b[bEnd - bStart] : after;
        while (bStart < bEnd) parentNode.insertBefore(b[bStart++], node);
      } else if (bEnd === bStart) {
        while (aStart < aEnd) {
          if (!map || !map.has(a[aStart])) a[aStart].remove();
          aStart++;
        }
      } else if (a[aStart] === b[bEnd - 1] && b[bStart] === a[aEnd - 1]) {
        const node = a[--aEnd].nextSibling;
        parentNode.insertBefore(b[bStart++], a[aStart++].nextSibling);
        parentNode.insertBefore(b[--bEnd], node);
        a[aEnd] = b[bEnd];
      } else {
        if (!map) {
          map = /* @__PURE__ */ new Map();
          let i = bStart;
          while (i < bEnd) map.set(b[i], i++);
        }
        const index = map.get(a[aStart]);
        if (index != null) {
          if (bStart < index && index < bEnd) {
            let i = aStart, sequence = 1, t;
            while (++i < aEnd && i < bEnd) {
              if ((t = map.get(a[i])) == null || t !== index + sequence) break;
              sequence++;
            }
            if (sequence > index - bStart) {
              const node = a[aStart];
              while (bStart < index) parentNode.insertBefore(b[bStart++], node);
            } else parentNode.replaceChild(b[bStart++], a[aStart++]);
          } else aStart++;
        } else a[aStart++].remove();
      }
    }
  }
  var $$EVENTS = "_$DX_DELEGATE";
  function render(code, element, init, options = {}) {
    let disposer;
    createRoot((dispose2) => {
      disposer = dispose2;
      element === document ? code() : insert(element, code(), !init && element.firstChild ? null : void 0, init);
    }, options.owner);
    return () => {
      disposer();
      element.textContent = "";
    };
  }
  function template(html, isImportNode, isSVG, isMathML) {
    let node;
    const create = () => {
      const t = isMathML ? document.createElementNS("http://www.w3.org/1998/Math/MathML", "template") : document.createElement("template");
      t.innerHTML = html;
      return isSVG ? t.content.firstChild.firstChild : isMathML ? t.firstChild : t.content.firstChild;
    };
    const fn = isImportNode ? () => untrack(() => document.importNode(node || (node = create()), true)) : () => (node || (node = create())).cloneNode(true);
    fn.cloneNode = fn;
    return fn;
  }
  function delegateEvents(eventNames, document2 = window.document) {
    const e = document2[$$EVENTS] || (document2[$$EVENTS] = /* @__PURE__ */ new Set());
    for (let i = 0, l = eventNames.length; i < l; i++) {
      const name = eventNames[i];
      if (!e.has(name)) {
        e.add(name);
        document2.addEventListener(name, eventHandler);
      }
    }
  }
  function setAttribute(node, name, value) {
    if (isHydrating(node)) return;
    if (value == null) node.removeAttribute(name);
    else node.setAttribute(name, value);
  }
  function className(node, value) {
    if (isHydrating(node)) return;
    if (value == null) node.removeAttribute("class");
    else node.className = value;
  }
  function style(node, value, prev) {
    if (!value) return prev ? setAttribute(node, "style") : value;
    const nodeStyle = node.style;
    if (typeof value === "string") return nodeStyle.cssText = value;
    typeof prev === "string" && (nodeStyle.cssText = prev = void 0);
    prev || (prev = {});
    value || (value = {});
    let v, s;
    for (s in prev) {
      value[s] == null && nodeStyle.removeProperty(s);
      delete prev[s];
    }
    for (s in value) {
      v = value[s];
      if (v !== prev[s]) {
        nodeStyle.setProperty(s, v);
        prev[s] = v;
      }
    }
    return prev;
  }
  function insert(parent, accessor, marker, initial) {
    if (marker !== void 0 && !initial) initial = [];
    if (typeof accessor !== "function") return insertExpression(parent, accessor, initial, marker);
    createRenderEffect((current) => insertExpression(parent, accessor(), current, marker), initial);
  }
  function isHydrating(node) {
    return !!sharedConfig.context && !sharedConfig.done && (!node || node.isConnected);
  }
  function eventHandler(e) {
    if (sharedConfig.registry && sharedConfig.events) {
      if (sharedConfig.events.find(([el, ev]) => ev === e)) return;
    }
    let node = e.target;
    const key = `$$${e.type}`;
    const oriTarget = e.target;
    const oriCurrentTarget = e.currentTarget;
    const retarget = (value) => Object.defineProperty(e, "target", {
      configurable: true,
      value
    });
    const handleNode = () => {
      const handler = node[key];
      if (handler && !node.disabled) {
        const data = node[`${key}Data`];
        data !== void 0 ? handler.call(node, data, e) : handler.call(node, e);
        if (e.cancelBubble) return;
      }
      node.host && typeof node.host !== "string" && !node.host._$host && node.contains(e.target) && retarget(node.host);
      return true;
    };
    const walkUpTree = () => {
      while (handleNode() && (node = node._$host || node.parentNode || node.host)) ;
    };
    Object.defineProperty(e, "currentTarget", {
      configurable: true,
      get() {
        return node || document;
      }
    });
    if (sharedConfig.registry && !sharedConfig.done) sharedConfig.done = _$HY.done = true;
    try {
      if (e.composedPath) {
        const path = e.composedPath();
        retarget(path[0]);
        for (let i = 0; i < path.length - 2; i++) {
          node = path[i];
          if (!handleNode()) break;
          if (node._$host) {
            node = node._$host;
            walkUpTree();
            break;
          }
          if (node.parentNode === oriCurrentTarget) {
            break;
          }
        }
      } else walkUpTree();
      retarget(oriTarget);
    } finally {
      e = node = null;
    }
  }
  function insertExpression(parent, value, current, marker, unwrapArray) {
    const hydrating = isHydrating(parent);
    if (hydrating) {
      !current && (current = [...parent.childNodes]);
      let cleaned = [];
      for (let i = 0; i < current.length; i++) {
        const node = current[i];
        if (node.nodeType === 8 && node.data.slice(0, 2) === "!$") node.remove();
        else cleaned.push(node);
      }
      current = cleaned;
    }
    while (typeof current === "function") current = current();
    if (value === current) return current;
    const t = typeof value, multi = marker !== void 0;
    parent = multi && current[0] && current[0].parentNode || parent;
    if (t === "string" || t === "number") {
      if (hydrating) return current;
      if (t === "number") {
        value = value.toString();
        if (value === current) return current;
      }
      if (multi) {
        let node = current[0];
        if (node && node.nodeType === 3) {
          node.data !== value && (node.data = value);
        } else node = document.createTextNode(value);
        current = cleanChildren(parent, current, marker, node);
      } else {
        if (current !== "" && typeof current === "string") {
          current = parent.firstChild.data = value;
        } else current = parent.textContent = value;
      }
    } else if (value == null || t === "boolean") {
      if (hydrating) return current;
      current = cleanChildren(parent, current, marker);
    } else if (t === "function") {
      createRenderEffect(() => {
        let v = value();
        while (typeof v === "function") v = v();
        current = insertExpression(parent, v, current, marker);
      });
      return () => current;
    } else if (Array.isArray(value)) {
      const array = [];
      const currentArray = current && Array.isArray(current);
      if (normalizeIncomingArray(array, value, current, unwrapArray)) {
        createRenderEffect(() => current = insertExpression(parent, array, current, marker, true));
        return () => current;
      }
      if (hydrating) {
        if (!array.length) return current;
        if (marker === void 0) return current = [...parent.childNodes];
        let node = array[0];
        if (node.parentNode !== parent) return current;
        const nodes = [node];
        while ((node = node.nextSibling) !== marker) nodes.push(node);
        return current = nodes;
      }
      if (array.length === 0) {
        current = cleanChildren(parent, current, marker);
        if (multi) return current;
      } else if (currentArray) {
        if (current.length === 0) {
          appendNodes(parent, array, marker);
        } else reconcileArrays(parent, current, array);
      } else {
        current && cleanChildren(parent);
        appendNodes(parent, array);
      }
      current = array;
    } else if (value.nodeType) {
      if (hydrating && value.parentNode) return current = multi ? [value] : value;
      if (Array.isArray(current)) {
        if (multi) return current = cleanChildren(parent, current, marker, value);
        cleanChildren(parent, current, null, value);
      } else if (current == null || current === "" || !parent.firstChild) {
        parent.appendChild(value);
      } else parent.replaceChild(value, parent.firstChild);
      current = value;
    } else ;
    return current;
  }
  function normalizeIncomingArray(normalized, array, current, unwrap) {
    let dynamic = false;
    for (let i = 0, len = array.length; i < len; i++) {
      let item = array[i], prev = current && current[normalized.length], t;
      if (item == null || item === true || item === false) ;
      else if ((t = typeof item) === "object" && item.nodeType) {
        normalized.push(item);
      } else if (Array.isArray(item)) {
        dynamic = normalizeIncomingArray(normalized, item, prev) || dynamic;
      } else if (t === "function") {
        if (unwrap) {
          while (typeof item === "function") item = item();
          dynamic = normalizeIncomingArray(normalized, Array.isArray(item) ? item : [item], Array.isArray(prev) ? prev : [prev]) || dynamic;
        } else {
          normalized.push(item);
          dynamic = true;
        }
      } else {
        const value = String(item);
        if (prev && prev.nodeType === 3 && prev.data === value) normalized.push(prev);
        else normalized.push(document.createTextNode(value));
      }
    }
    return dynamic;
  }
  function appendNodes(parent, array, marker = null) {
    for (let i = 0, len = array.length; i < len; i++) parent.insertBefore(array[i], marker);
  }
  function cleanChildren(parent, current, marker, replacement) {
    if (marker === void 0) return parent.textContent = "";
    const node = replacement || document.createTextNode("");
    if (current.length) {
      let inserted = false;
      for (let i = current.length - 1; i >= 0; i--) {
        const el = current[i];
        if (node !== el) {
          const isParent = el.parentNode === parent;
          if (!inserted && !i) isParent ? parent.replaceChild(node, el) : parent.insertBefore(node, marker);
          else isParent && el.remove();
        } else inserted = true;
      }
    } else parent.insertBefore(node, marker);
    return [node];
  }

  // src/app/store.ts
  var ENG = AtlasEngine;
  var C = null;
  var ctx = () => {
    if (!C) throw new Error("viewer state read before start");
    return C;
  };
  var setCtx = (c) => {
    C = c;
  };
  var [snap, setSnap] = createSignal(null);
  var [diff, setDiff] = createSignal(null);
  var [cur, setCur] = createSignal("");
  var [inspected, setInspected] = createSignal(null);
  var [view, setViewSignal] = createSignal("tree");
  var [gScope, setGScope] = createSignal("cmd");
  var [gEmph, setGEmph] = createSignal(true);
  var [diffOn, setDiffOn] = createSignal(false);
  var [hb, setHb] = createSignal(0);
  var [hh, setHh] = createSignal(0);
  var [filter, setFilter] = createSignal("");
  var [results, setResults] = createSignal(null);
  var [resultsOpen, setResultsOpen] = createSignal(false);
  var shortest = (cmdId) => ENG.shortest(snap(), cmdId);
  var pathTo = (cmdId, id) => ENG.pathTo(snap(), cmdId, id);
  var kinship = (id) => ENG.kinship(snap(), id);
  var callersOf = (id) => ENG.callersOf(snap(), id);
  var nearestCmd = (id) => ENG.nearestCmd(snap(), id);
  var impactOf = (cid) => diff()?.impact.find((x) => x.c.id === cid) ?? null;

  // src/app/text.ts
  var DLABEL = { add: "추가", mod: "수정", del: "삭제" };
  var dlabel = (d) => DLABEL[d];
  var RULE_LABEL = { deps: "의존성 또는 빌드 파일 변경", coupling: "데이터로 결합된 코드 변경", hub: "공통 유틸 변경", dyn: "dyn 구현체를 거치는 경로" };
  var VERDICT = {
    select: ["선택 실행", "영향받는 테스트만 돌려도 됩니다"],
    widen: ["선택 범위 넓힘", "선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다"],
    full: ["전체 실행 필요", "그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다"]
  };
  var KIND_LABEL = { dir: "직접", ind: "간접", data: "데이터 결합", new: "새 커맨드" };
  var EK = { mw: ["ek-mw", "미들웨어"], dyn: ["ek-dyn", "dyn 구현체"], chan: ["ek-chan", "채널 ⇢"], net: ["ek-net", "네트워크 ⇢"] };
  var groupOf = (id) => {
    const g = ctx().COUPLINGS.find((x) => x.id === id);
    if (!g) throw new Error("coupling " + id + " not in the data");
    return g;
  };
  function ruleDetail(r) {
    const ev = r.evidence, { COUPLINGS, POLICY } = ctx(), F = snap().F;
    if (r.id === "deps") return r.hit ? (ev.paths || []).join(", ") + " 변경. 함수 diff에 드러나지 않는 동작 변화가 있을 수 있다." : (POLICY.fullRunLabel || "전체 실행 대상 파일") + " 변경 없음";
    if (r.id === "coupling") return r.hit ? (ev.groups || []).map((id) => groupOf(id).label + ": " + groupOf(id).note).join(" ") + " 결합된 쪽에 닿는 테스트를 함께 고른다." : COUPLINGS.length ? "등록된 데이터 결합(" + COUPLINGS.map((g) => g.label).join(", ") + ")에 닿는 변경 없음" : "등록된 데이터 결합 없음";
    if (r.id === "hub") return r.hit ? (ev.fns || []).map((id) => F[id].name).join(", ") + " 변경. 호출 지점이 많아 " + (ev.crates || []).join(", ") + "에 의존하는 crate 전체 테스트로 넓힌다." : "공통 유틸로 표시된 함수 변경 없음";
    return r.hit ? "구현체 전부를 영향 범위에 넣었다." : "영향 경로에 dyn 호출 없음";
  }
  function reasonText(r) {
    const F = snap().F;
    if (r.kind === "new") return "이 비교에서 추가된 테스트";
    if (r.kind === "call") return "→ " + F[r.fn].name + (r.d === 1 ? " (직접 호출)" : " (" + r.d + "단계)");
    return "데이터 결합: " + groupOf(r.group).label + " (" + F[r.fn].name + ")";
  }
  var esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
  var RX = /(\/\/[^\n]*)|("(?:\\.|[^"\\])*")|(b?'(?:\\.|[^'\\])')|(#\[[^\]]*\])|\b(fn|pub|async|await|let|mut|if|else|match|for|while|loop|in|return|impl|trait|struct|enum|use|mod|self|Self|Some|None|Ok|Err|move|ref|where|as|const|static|crate|super|continue|break|dyn|true|false)\b|\b([A-Z][A-Za-z0-9_]*)\b|\b([a-z_][a-z0-9_]*)!|\b(\d[\d_]*)\b|('[a-z_]+)/g;
  var CLS = [null, "t-com", "t-str", "t-str", "t-attr", "t-kw", "t-type", "t-mac", "t-num", "t-lt"];
  function hl(line) {
    let out = "", last = 0, m;
    RX.lastIndex = 0;
    while (m = RX.exec(line)) {
      out += esc(line.slice(last, m.index));
      const gi = m.findIndex((g, i) => i > 0 && g !== void 0);
      out += '<span class="' + CLS[gi] + '">' + esc(m[0]) + "</span>";
      last = m.index + m[0].length;
    }
    return out + esc(line.slice(last));
  }
  var codeLines = (f) => f.code.split("\n").map((l, i) => '<span class="ln" data-n="' + (f.line + i) + '">' + (hl(l) || " ") + "</span>").join("");
  var codeBlockHTML = (f) => '<div class="codecap"><span>' + esc(f.file) + ":" + f.line + "</span><span>" + esc(ctx().CR[f.cr]) + '</span></div><pre class="code">' + codeLines(f) + "</pre>";
  var crateChipHTML = (cr, n) => '<span class="crate"><i style="background:var(--cr' + ctx().CRI[cr] + ')"></i>' + esc(ctx().CR[cr]) + (n ? " · " + n : "") + "</span>";
  var ekTagHTML = (e) => {
    const k = e && EK[e.k];
    return e && k ? '<span class="ek ' + k[0] + '">' + esc(e.via || k[1]) + "</span>" : "";
  };

  // src/app/bits.tsx
  var _tmpl$ = /* @__PURE__ */ template(`<span class=crate><i>`);
  var _tmpl$2 = /* @__PURE__ */ template(`<span>`);
  var _tmpl$3 = /* @__PURE__ */ template(`<div class=codecap><span>:</span><span>`);
  var _tmpl$4 = /* @__PURE__ */ template(`<pre class=code>`);
  function CrateChip(p) {
    return (() => {
      var _el$ = _tmpl$(), _el$2 = _el$.firstChild;
      insert(_el$, () => ctx().CR[p.cr], null);
      insert(_el$, (() => {
        var _c$ = memo(() => !!p.n);
        return () => _c$() ? " · " + p.n : "";
      })(), null);
      createRenderEffect((_$p) => style(_el$2, "background:var(--cr" + ctx().CRI[p.cr] + ")", _$p));
      return _el$;
    })();
  }
  function EkTag(p) {
    const k = p.e && EK[p.e.k];
    return p.e && k ? (() => {
      var _el$3 = _tmpl$2();
      insert(_el$3, () => p.e.via || k[1]);
      createRenderEffect(() => className(_el$3, "ek " + k[0]));
      return _el$3;
    })() : null;
  }
  function CodeBlock(p) {
    return [(() => {
      var _el$4 = _tmpl$3(), _el$5 = _el$4.firstChild, _el$6 = _el$5.firstChild, _el$7 = _el$5.nextSibling;
      insert(_el$5, () => p.f.file, _el$6);
      insert(_el$5, () => p.f.line, null);
      insert(_el$7, () => ctx().CR[p.f.cr]);
      return _el$4;
    })(), (() => {
      var _el$8 = _tmpl$4();
      createRenderEffect(() => _el$8.innerHTML = codeLines(p.f));
      return _el$8;
    })()];
  }

  // src/app/later.ts
  function afterPaint(f) {
    let done = false, t = 0;
    const run = () => {
      if (done) return;
      done = true;
      clearTimeout(t);
      clearTimeout(fallback);
      f();
    };
    const fallback = setTimeout(run, 1e3);
    requestAnimationFrame(() => requestAnimationFrame(() => {
      t = setTimeout(run, 0);
    }));
    return () => {
      done = true;
      clearTimeout(t);
      clearTimeout(fallback);
    };
  }
  function progressive(total, first, step) {
    if (total <= first) return () => total;
    const [n, setN] = createSignal(first);
    let stop = afterPaint(function more() {
      const next = Math.min(total, n() + step);
      setN(next);
      if (next < total) stop = afterPaint(more);
    });
    onCleanup(() => stop());
    return n;
  }

  // src/app/tree.ts
  var expandDepth = 3;
  var firstSeen = /* @__PURE__ */ new Map();
  var tree = () => document.getElementById("tree");
  var isNode = (x) => !!x && x.classList.contains("node");
  function makeNode(id, depth, e, anc) {
    const S = snap(), f = S.F[id], kids = S.E[id] || [], cyc = anc.includes(id), dup = firstSeen.has(id);
    const node = document.createElement("div");
    node.className = "node" + (f.hub ? " hub" : "");
    node.dataset.id = id;
    node._depth = depth;
    node._anc = anc.concat(id);
    const canOpen = kids.length > 0 && !cyc;
    node.innerHTML = '<div class="row' + (e && e.d === "del" ? " edel" : "") + '"><button class="caret' + (canOpen ? "" : " none") + '" aria-expanded="false" aria-label="하위 호출 펼치기"' + (canOpen ? "" : ' tabindex="-1"') + '>▸</button><span class="step" title="커맨드에서 이 갈래로 몇 번째 호출인지">' + depth + "</span>" + ekTagHTML(e) + '<button class="fname">' + esc(f.name) + "</button>" + (f.d ? '<span class="dchip d-' + f.d + '">' + dlabel(f.d) + "</span>" : "") + crateChipHTML(f.cr) + (e && e.cond ? '<span class="cond">' + esc(e.cond) + "</span>" : "") + (e && e.d ? '<span class="dchip d-' + e.d + '">' + (e.d === "add" ? "호출 추가" : "호출 삭제") + "</span>" : "") + (f.hub ? '<span class="tag">공통 유틸 · ' + esc(f.hub) + "</span>" : "") + (cyc ? '<span class="tag">순환</span>' : "") + (dup && !cyc ? '<button class="jump">위에도 나옴 · 이동</button>' : "") + '<span class="rowsp"></span><button class="codebtn" aria-pressed="false">코드</button></div><div class="sum">' + esc(f.sum) + '</div><div class="codewrap" hidden></div><div class="kids" hidden></div>';
    if (!dup) firstSeen.set(id, node);
    node._auto = canOpen && !dup && depth < expandDepth;
    return node;
  }
  function expand(node, open) {
    const kidsEl = node.querySelector(":scope > .kids"), caret = node.querySelector(":scope > .row .caret");
    if (caret.classList.contains("none")) return;
    if (open && !node._rendered) {
      node._rendered = true;
      for (const e of snap().E[node.dataset.id] || []) {
        const child = makeNode(e.to, node._depth + 1, e, node._anc);
        kidsEl.appendChild(child);
        if (child._auto) expand(child, true);
      }
    }
    kidsEl.hidden = !open;
    caret.setAttribute("aria-expanded", String(open));
  }
  function renderTree() {
    firstSeen = /* @__PURE__ */ new Map();
    const t = tree();
    t.innerHTML = "";
    const root = makeNode(snap().CMD[cur()].root, 1, null, []);
    t.appendChild(root);
    if (expandDepth > 1) expand(root, true);
  }
  function setDepth(d, inspected2) {
    expandDepth = d;
    for (const [id, b] of [["d3", 3], ["dall", 99], ["d1", 1]]) document.getElementById(id).setAttribute("aria-pressed", String(b === d));
    renderTree();
    const n = inspected2 && firstSeen.get(inspected2);
    if (n && n.offsetParent) n.classList.add("sel");
  }
  var clearSel = () => document.querySelectorAll(".node.sel").forEach((n) => n.classList.remove("sel"));
  function markSelected(id) {
    clearSel();
    const n = id && firstSeen.get(id);
    if (n) n.classList.add("sel");
  }
  function flash(node) {
    node.classList.remove("flash");
    void node.offsetWidth;
    node.classList.add("flash");
    node.scrollIntoView({ block: "center", behavior: "smooth" });
  }
  function openPath(path, doFlash) {
    let node = tree().querySelector(":scope > .node");
    for (let i = 1; i < path.length; i++) {
      expand(node, true);
      const next = [...node.querySelector(":scope > .kids").children].find((c) => c.dataset.id === path[i]);
      if (!isNode(next || null)) break;
      node = next;
    }
    clearSel();
    node.classList.add("sel");
    if (doFlash) flash(node);
  }
  function bindTree(inspect2) {
    tree().addEventListener("click", (ev) => {
      const t = ev.target.closest("button");
      if (!t) return;
      const node = t.closest(".node");
      if (!isNode(node)) return;
      const id = node.dataset.id;
      if (t.classList.contains("caret")) return expand(node, t.getAttribute("aria-expanded") !== "true");
      if (t.classList.contains("fname")) {
        clearSel();
        node.classList.add("sel");
        return inspect2(id);
      }
      if (t.classList.contains("jump")) {
        const first = firstSeen.get(id);
        if (!first) return;
        let a = first.parentElement && first.parentElement.closest(".node");
        while (isNode(a)) {
          expand(a, true);
          a = a.parentElement && a.parentElement.closest(".node");
        }
        return flash(first);
      }
      if (t.classList.contains("codebtn")) {
        const w = node.querySelector(":scope > .codewrap"), on = w.hidden;
        if (on && !w.innerHTML) w.innerHTML = codeBlockHTML(snap().F[id]);
        w.hidden = !on;
        t.setAttribute("aria-pressed", String(on));
      }
    });
  }

  // src/app/graph.ts
  var vp = { x: 0, y: 0, k: 1 };
  var GL = null;
  var LAYOUTS = {};
  var LIMIT = 400;
  var LIMITS = {};
  function clearLayouts() {
    for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k];
    for (const k of Object.keys(LIMITS)) delete LIMITS[k];
    GL = null;
  }
  function expandMap() {
    const key = gScope() === "all" ? "all" : cur();
    LIMITS[key] = (LIMITS[key] || LIMIT) + LIMIT;
    delete LAYOUTS[key];
    renderGraph(true);
  }
  var clearCachedLayouts = () => {
    for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k];
  };
  var $ = (s) => document.querySelector(s);
  var KINDS = ["call", "entry", "mw", "dyn", "chan", "net", "up", "down", "dadd", "ddel"];
  var MONO = '500 12px "JetBrains Mono", ui-monospace, monospace';
  var MONO_S = '500 10.5px "JetBrains Mono", ui-monospace, monospace';
  var mctx = document.createElement("canvas").getContext("2d");
  function tw(s, font) {
    if (!mctx) return s.length * 7.3;
    mctx.font = font || MONO;
    return mctx.measureText(s).width || s.length * 7.3;
  }
  function buildLayout(key) {
    const cached = LAYOUTS[key];
    if (cached) return cached;
    const S = snap(), F = S.F, E = S.E, CR = ctx().CR, limit = LIMITS[key] || LIMIT, showD = key !== "all";
    const sc = key === "all" ? ENG.repoScene(S, limit) : ENG.scene(S, key, limit);
    const L = { nodes: [], clusters: [], edges: [], w: 0, h: 0, pos: {} };
    if (!sc) return L;
    const nodes = sc.nodes.map((n) => {
      const base = { kind: n.kind, ref: n.ref, count: n.count, x: 0, y: 0 };
      switch (n.kind) {
        case "cmd": {
          const c = S.CMD[n.ref];
          return { ...base, id: "cmd:" + n.ref, c, label: c.label, w: tw(c.verb, MONO_S) + tw(c.label) + 44, h: 34 };
        }
        case "fn":
          return { ...base, id: n.ref, label: F[n.ref].name, w: tw(F[n.ref].name) + (showD ? 50 : 30), h: 30 };
        case "more": {
          const label = "+" + n.count.toLocaleString() + "개 더";
          return { ...base, id: "more:" + n.ref, label, w: tw(label) + 30, h: 30 };
        }
        case "crate": {
          const label = (CR[n.ref] || n.ref) + " · 함수 " + n.count.toLocaleString() + "개";
          return { ...base, id: "cr:" + n.ref, label, w: tw(label) + 30, h: 30 };
        }
        default: {
          const label = n.ref + " · 커맨드 " + n.count.toLocaleString() + "개";
          return { ...base, id: "grp:" + n.ref, label, w: tw(label) + 30, h: 34 };
        }
      }
    });
    const placed = ENG.layout(nodes.map((n, i) => [n.w, n.h, sc.nodes[i].rank, sc.nodes[i].region]), sc.edges.map((e) => [e.from, e.to]), sc.regions.length);
    nodes.forEach((n, i) => {
      [n.x, n.y] = placed.nodes[i];
      L.nodes.push(n);
      L.pos[n.id] = n;
    });
    sc.regions.forEach((r, i) => {
      const { rects, titles } = placed.regions[i];
      if (!rects.length) return;
      const title = r.kind === "cmd" ? "외부 커맨드" : r.kind === "crates" ? "crate (함수가 많아 crate 단위로 접음)" : CR[r.cr];
      L.clusters.push({ id: r.kind === "cmd" ? "cl:cmd" : r.kind === "crates" ? "cl:crates" : "cl:" + r.cr, title, cr: r.cr || void 0, rects, titles });
    });
    sc.edges.forEach((e, i) => {
      const v = nodes[e.from].id, w = nodes[e.to].id, se = e.arc !== null ? E[v][e.arc] : null, p = placed.edges[i], pts = [];
      for (let j = 0; j < p.length; j += 2) pts.push({ x: p[j], y: p[j + 1] });
      L.edges.push({ v, w, k: se ? se.k : e.kind, cond: se ? se.cond : void 0, dd: se ? se.d || "" : "", n: e.count, pts });
    });
    L.w = placed.w;
    L.h = placed.h;
    return LAYOUTS[key] = L;
  }
  var fx = (v) => v.toFixed(1);
  function pathD(p) {
    let d = "M" + fx(p[0].x) + "," + fx(p[0].y);
    if (p.length === 2) return d + "L" + fx(p[1].x) + "," + fx(p[1].y);
    for (let i = 1; i < p.length - 1; i++) {
      const last = i === p.length - 2, ex = last ? p[i + 1].x : (p[i].x + p[i + 1].x) / 2, ey = last ? p[i + 1].y : (p[i].y + p[i + 1].y) / 2;
      d += "Q" + fx(p[i].x) + "," + fx(p[i].y) + " " + fx(ex) + "," + fx(ey);
    }
    return d;
  }
  function nodeName(id) {
    const S = snap(), n = GL && GL.pos[id];
    if (id.indexOf("cmd:") === 0) {
      const c = S.CMD[id.slice(4)];
      return c.verb + " " + c.label;
    }
    return n && n.kind !== "fn" ? n.label : S.F[id].name;
  }
  function dmark(d, w) {
    if (!diff() || !d) return "";
    const pw = 30;
    return '<g class="dm d-' + d + '" transform="translate(' + fx(w - pw + 8) + ',-8)"><rect width="' + pw + '" height="15" rx="4"/><text x="' + pw / 2 + '" y="11" text-anchor="middle">' + dlabel(d) + "</text></g>";
  }
  var FADE_LIMIT = 150;
  function renderGraph(keepVP) {
    const svg = $("#gsvg");
    const S = snap(), F = S.F, CRI = ctx().CRI;
    const L = GL = buildLayout(gScope() === "all" ? "all" : cur()), sp = gScope() === "cmd" ? shortest(cur()) : null;
    let s = "<defs>" + KINDS.map((k) => '<marker id="ar-' + k + '" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" class="mk-' + k + '"/></marker>').join("") + '</defs><g id="vp">';
    for (const c of L.clusters) {
      s += '<g class="gcl' + (c.id === "cl:cmd" ? " gcl-cmd" : "") + '">' + c.rects.map(([rx, ry, rw, rh]) => '<rect class="area" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '" rx="' + (rh > 20 ? 10 : 0) + '"/>').join("") + c.titles.map(([x, y]) => (c.cr ? '<rect x="' + fx(x + 12) + '" y="' + fx(y + 12) + '" width="8" height="8" rx="2" style="fill:var(--cr' + CRI[c.cr] + ')"/>' : "") + '<text x="' + fx(x + (c.cr ? 26 : 12)) + '" y="' + fx(y + 20) + '">' + esc(c.title) + "</text>").join("") + "</g>";
    }
    for (const e of L.edges) s += '<path class="ge k-' + e.k + (e.dd ? " d-" + e.dd : "") + '" data-k="' + e.k + '" data-dd="' + e.dd + '" data-v="' + e.v + '" data-w="' + e.w + '" d="' + pathD(e.pts) + '" marker-end="url(#ar-' + (e.dd ? "d" + e.dd : e.k) + ')"><title>' + esc(nodeName(e.v) + " → " + nodeName(e.w) + (e.cond ? " " + e.cond : "") + (e.n > 1 ? " · 호출 " + e.n.toLocaleString() + "개" : "")) + "</title></path>";
    for (const n of L.nodes) {
      const x = n.x - n.w / 2, y = n.y - n.h / 2, ty = n.h / 2 + 4;
      if (n.kind === "cmd" && n.c) {
        const c = n.c;
        s += '<g class="gn cmdn' + (c.d ? " d-" + c.d : "") + '" data-id="' + n.id + '" tabindex="0" role="button" transform="translate(' + fx(x) + "," + fx(y) + ')"><title>' + esc(c.verb + " " + c.label + " · " + c.desc) + '</title><rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="17"/><text class="vb" x="14" y="' + ty + '">' + esc(c.verb) + '</text><text x="' + fx(24 + tw(c.verb, MONO_S)) + '" y="' + ty + '">' + esc(c.label) + '</text><g class="badge" style="display:none"><rect/><text/></g>' + dmark(c.d, n.w) + "</g>";
      } else if (n.kind !== "fn") {
        const cls = n.kind === "more" ? " moren" : n.kind === "crate" ? " craten" : " grpn", tip = n.kind === "more" ? "이 crate에서 지도에 다 그리지 않은 함수 " + n.count.toLocaleString() + "개. 누르면 400개 더 그립니다" : n.label;
        s += '<g class="gn' + cls + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + "," + fx(y) + ')"><title>' + esc(tip) + '</title><rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="7"/>' + (n.kind === "crate" ? '<rect x="5" y="7" width="3" height="' + (n.h - 14) + '" rx="1.5" style="fill:var(--cr' + CRI[n.ref] + ')"/>' : "") + '<text x="16" y="' + ty + '">' + esc(n.label) + "</text></g>";
      } else {
        const f = F[n.id], st = sp && sp.get(n.id);
        s += '<g class="gn' + (f.d ? " d-" + f.d : "") + '" data-id="' + n.id + '" tabindex="0" role="button" transform="translate(' + fx(x) + "," + fx(y) + ')"><title>' + esc(f.name + " · " + f.sum) + '</title><rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="7"/><rect x="5" y="7" width="3" height="' + (n.h - 14) + '" rx="1.5" style="fill:var(--cr' + CRI[f.cr] + ')"/>' + (sp ? '<text class="dn" x="16" y="' + ty + '">' + (st ? st.d : "–") + "</text>" : "") + '<text x="' + (sp ? 36 : 16) + '" y="' + ty + '">' + esc(f.name) + "</text>" + dmark(f.d, n.w) + "</g>";
      }
    }
    svg.innerHTML = s + "</g>";
    svg.classList.toggle("many", Object.keys(L.pos).length > FADE_LIMIT);
    renderMini();
    if (keepVP) setVP();
    else initialView();
    applyHighlight();
  }
  function applyHighlight() {
    if (!GL || view() !== "graph") return;
    const svg = $("#gsvg"), S = inspected(), has = !!(S && GL.pos[S]), on = gEmph() && has, fwd = {}, rev = {};
    for (const e of GL.edges) {
      (fwd[e.v] = fwd[e.v] || []).push(e.w);
      (rev[e.w] = rev[e.w] || []).push(e.v);
    }
    const walk = (st, adj) => {
      const seen = /* @__PURE__ */ new Set(), q = [st];
      while (q.length) {
        const u = q.pop();
        for (const v of adj[u] || []) if (!seen.has(v)) {
          seen.add(v);
          q.push(v);
        }
      }
      seen.delete(st);
      return seen;
    };
    const up = has && S ? walk(S, rev) : /* @__PURE__ */ new Set(), down = has && S ? walk(S, fwd) : /* @__PURE__ */ new Set();
    const kin = new Map(has && S ? kinship(S).map((k) => [k.c.id, k]) : []);
    const set = (el, k, v) => {
      if (el.getAttribute(k) !== v) el.setAttribute(k, v);
    };
    svg.querySelectorAll(".gn").forEach((g) => {
      const id = g.dataset.id, isUp = on && up.has(id), isDown = on && !isUp && down.has(id);
      g.classList.toggle("sel", id === S);
      g.classList.toggle("up", isUp);
      g.classList.toggle("down", isDown);
      g.classList.toggle("dim", on && id !== S && !isUp && !isDown);
      g.classList.toggle("cur", id === "cmd:" + cur());
      const b = g.querySelector(".badge");
      if (!b) return;
      const k = kin.get(id.slice(4));
      if (!k) {
        if (b.style.display !== "none") b.style.display = "none";
        return;
      }
      const label = k.d + "촌" + (k.ind ? " · 간접" : "");
      b.classList.toggle("ind", !!k.ind);
      if (b.style.display) b.style.display = "";
      const t = b.querySelector("text");
      if (t.textContent === label) return;
      const w = tw(label, '600 11px "IBM Plex Sans KR", sans-serif') + 16;
      const bx = +g.querySelector(".box").getAttribute("width") - w + 8, r = b.querySelector("rect");
      set(r, "x", fx(bx));
      set(r, "y", "-12");
      set(r, "width", fx(w));
      set(r, "height", "20");
      set(r, "rx", "10");
      set(t, "x", fx(bx + w / 2));
      set(t, "y", "2");
      t.textContent = label;
    });
    svg.querySelectorAll(".ge").forEach((p) => {
      const v = p.dataset.v, w = p.dataset.w, isUp = on && up.has(v) && (up.has(w) || w === S), isDown = on && !isUp && (v === S || down.has(v)) && down.has(w);
      p.classList.toggle("up", isUp);
      p.classList.toggle("down", isDown);
      p.classList.toggle("dim", on && !isUp && !isDown);
      set(p, "marker-end", "url(#ar-" + (isUp ? "up" : isDown ? "down" : p.dataset.dd ? "d" + p.dataset.dd : p.dataset.k) + ")");
    });
    $("#gmini").querySelectorAll(".mini-n").forEach((n) => {
      const id = n.dataset.id;
      set(n, "class", "mini-n" + (id === S ? " sel" : on && up.has(id) ? " up" : on && down.has(id) ? " down" : ""));
    });
  }
  function renderMini() {
    const m = $("#gmini");
    if (!GL) {
      m.innerHTML = "";
      return;
    }
    m.setAttribute("viewBox", "0 0 " + fx(GL.w) + " " + fx(GL.h));
    m.setAttribute("preserveAspectRatio", "xMidYMid meet");
    let s = "";
    for (const c of GL.clusters) for (const [rx, ry, rw, rh] of c.rects) s += '<rect class="mini-cl" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '"/>';
    for (const n of GL.nodes) s += '<rect class="mini-n" data-id="' + n.id + '" x="' + fx(n.x - n.w / 2) + '" y="' + fx(n.y - n.h / 2) + '" width="' + fx(n.w) + '" height="' + n.h + '" rx="6"/>';
    m.innerHTML = s + '<rect class="mini-vp" id="minivp"/>';
  }
  function updateMiniVP() {
    const r = $("#gsvg").getBoundingClientRect(), v = document.getElementById("minivp");
    if (!v || !r.width) return;
    v.setAttribute("x", fx(-vp.x / vp.k));
    v.setAttribute("y", fx(-vp.y / vp.k));
    v.setAttribute("width", fx(r.width / vp.k));
    v.setAttribute("height", fx(r.height / vp.k));
  }
  function centerOn(gx, gy, k) {
    const r = $("#gsvg").getBoundingClientRect();
    vp = { k, x: r.width / 2 - gx * k, y: r.height / 2 - gy * k };
    setVP();
  }
  function initialView() {
    fit();
    if (!GL || vp.k >= 0.75) return;
    const id = inspected(), S = id && GL.pos[id];
    if (!id || !S) {
      const c = GL.nodes.find((x) => x.kind === "cmd");
      if (c) centerOn(c.x, c.y, 0.85);
      return;
    }
    const rev = {};
    for (const e of GL.edges) (rev[e.w] = rev[e.w] || []).push(e.v);
    const seen = /* @__PURE__ */ new Set([id]), q = [id];
    while (q.length) {
      const u = q.pop();
      for (const v of rev[u] || []) if (!seen.has(v)) {
        seen.add(v);
        q.push(v);
      }
    }
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const s of seen) {
      const n = GL.pos[s];
      x0 = Math.min(x0, n.x - n.w / 2);
      x1 = Math.max(x1, n.x + n.w / 2);
      y0 = Math.min(y0, n.y - n.h / 2);
      y1 = Math.max(y1, n.y + n.h / 2);
    }
    const r = $("#gsvg").getBoundingClientRect();
    const kf = 0.9 * Math.min(r.width / (x1 - x0 + 40), r.height / (y1 - y0 + 40));
    if (kf >= 0.7) {
      centerOn((x0 + x1) / 2, (y0 + y1) / 2, Math.min(1, kf));
      return;
    }
    centerOn(S.x, S.y - r.height * 0.12 / 0.85, 0.85);
  }
  function setVP() {
    const g = document.getElementById("vp");
    if (g) g.setAttribute("transform", "translate(" + fx(vp.x) + "," + fx(vp.y) + ") scale(" + vp.k.toFixed(4) + ")");
    updateMiniVP();
  }
  function fit() {
    if (!GL) return;
    const r = $("#gsvg").getBoundingClientRect();
    if (!r.width) return;
    const k = Math.min(r.width / GL.w, r.height / GL.h, 1.15);
    vp = { k, x: (r.width - GL.w * k) / 2, y: (r.height - GL.h * k) / 2 };
    setVP();
  }
  function zoomAt(f, px, py) {
    const k = Math.min(3, Math.max(0.12, vp.k * f));
    vp.x = px - (px - vp.x) * (k / vp.k);
    vp.y = py - (py - vp.y) * (k / vp.k);
    vp.k = k;
    setVP();
  }
  function focusSel() {
    const id = inspected(), n = GL && id && GL.pos[id];
    if (n) centerOn(n.x, n.y, Math.max(vp.k, 0.85));
  }
  function zoomCenter(f) {
    const r = $("#gsvg").getBoundingClientRect();
    zoomAt(f, r.width / 2, r.height / 2);
  }
  function bindGraph(pick) {
    const m = $("#gmini");
    let drag = false;
    const go = (e) => {
      const pt = m.createSVGPoint();
      pt.x = e.clientX;
      pt.y = e.clientY;
      const ctm = m.getScreenCTM();
      if (!ctm) return;
      const p = pt.matrixTransform(ctm.inverse());
      centerOn(p.x, p.y, vp.k);
    };
    m.addEventListener("pointerdown", (e) => {
      drag = true;
      try {
        m.setPointerCapture(e.pointerId);
      } catch {
      }
      go(e);
    });
    m.addEventListener("pointermove", (e) => {
      if (drag) go(e);
    });
    m.addEventListener("pointerup", () => {
      drag = false;
    });
    m.addEventListener("pointercancel", () => {
      drag = false;
    });
    const svg = $("#gsvg");
    let dn = null;
    svg.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      dn = { x: e.clientX, y: e.clientY, vx: vp.x, vy: vp.y, node: e.target.closest(".gn"), moved: false, pid: e.pointerId };
    });
    svg.addEventListener("pointermove", (e) => {
      if (!dn) return;
      const dx = e.clientX - dn.x, dy = e.clientY - dn.y;
      if (!dn.moved && Math.hypot(dx, dy) > 4) {
        dn.moved = true;
        try {
          svg.setPointerCapture(dn.pid);
        } catch {
        }
        svg.classList.add("dragging");
      }
      if (dn.moved) {
        vp.x = dn.vx + dx;
        vp.y = dn.vy + dy;
        setVP();
      }
    });
    svg.addEventListener("pointerup", () => {
      if (dn && !dn.moved && dn.node) pick(dn.node.dataset.id);
      svg.classList.remove("dragging");
      dn = null;
    });
    svg.addEventListener("pointercancel", () => {
      svg.classList.remove("dragging");
      dn = null;
    });
    svg.addEventListener("wheel", (e) => {
      e.preventDefault();
      const r = svg.getBoundingClientRect();
      zoomAt(Math.exp(-e.deltaY * 15e-4), e.clientX - r.left, e.clientY - r.top);
    }, { passive: false });
    svg.addEventListener("keydown", (e) => {
      const n = e.target.closest && e.target.closest(".gn");
      if (n && (e.key === "Enter" || e.key === " ")) {
        e.preventDefault();
        pick(n.dataset.id);
      }
    });
  }

  // src/app/actions.ts
  var $2 = (s) => document.querySelector(s);
  function inspect(id) {
    setInspected(id);
    applyHighlight();
  }
  function selectCmd(id, keep = false) {
    setCur(id);
    renderTree();
    if (view() === "graph") renderGraph(gScope() === "all");
    if (!keep) {
      const i = inspected(), target = i && shortest(id).has(i) ? i : snap().CMD[id].root;
      reveal(id, target, false);
    }
  }
  function reveal(cmdId, id, flash2) {
    if (cmdId !== cur()) selectCmd(cmdId, true);
    const p = pathTo(cmdId, id);
    if (!p) {
      inspect(id);
      return;
    }
    openPath(p.map((s) => s.id), flash2);
    inspect(id);
  }
  var focusIfGraph = () => {
    if (view() === "graph") focusSel();
  };
  function inspectLink(id) {
    if (shortest(cur()).has(id)) reveal(cur(), id, true);
    else {
      const n = nearestCmd(id);
      if (n) reveal(n.c.id, id, true);
      else inspect(id);
    }
    focusIfGraph();
  }
  function runSearch(q) {
    const rows = ENG.search(snap(), q).map(({ f, s }) => ({ f, s, n: nearestCmd(f.id) }));
    $2("#q").value = q;
    setResults({ q, rows });
    setResultsOpen(true);
  }
  function revealFromSearch(id) {
    const n = nearestCmd(id);
    setResultsOpen(false);
    if (n) reveal(n.c.id, id, true);
    else inspect(id);
    focusIfGraph();
  }
  function setView(v, scope) {
    setViewSignal(v);
    if (scope) setGScope(scope);
    const s = gScope();
    $2("#vt-tree").setAttribute("aria-selected", String(v === "tree"));
    $2("#vt-graph").setAttribute("aria-selected", String(v === "graph"));
    $2("#vt-impact").setAttribute("aria-selected", String(v === "impact"));
    $2("#treeview").hidden = v !== "tree";
    $2("#graphview").hidden = v !== "graph";
    $2("#impactview").hidden = v !== "impact";
    $2("#chead").hidden = v === "impact";
    $2("#chead").classList.toggle("compact", v === "graph");
    $2("#gs-cmd").setAttribute("aria-pressed", String(s === "cmd"));
    $2("#gs-all").setAttribute("aria-pressed", String(s === "all"));
    try {
      history.replaceState(null, "", "#" + (v === "tree" ? "tree" : v === "impact" ? "impact" : s === "all" ? "graph-all" : "graph"));
    } catch {
    }
    if (v === "graph") requestAnimationFrame(() => renderGraph(false));
    else if (v === "tree") markSelected(inspected());
  }
  var chooseDepth = (d) => setDepth(d, inspected());
  function graphPick(id) {
    if (id.indexOf("cmd:") === 0) return selectCmd(id.slice(4));
    if (id.indexOf("more:") === 0) return expandMap();
    if (id.indexOf("cr:") === 0 || id.indexOf("grp:") === 0) return;
    if (shortest(cur()).has(id)) reveal(cur(), id, false);
    else inspect(id);
  }
  function loadSnapshot() {
    const { atlas } = ctx();
    const d = diffOn() ? atlas.diff(hb(), hh()) : null;
    return { d, s: d ? d.U : atlas.snapshot(hh()) };
  }
  function refreshAll(focusChange) {
    const { d, s } = loadSnapshot();
    clearLayouts();
    let c = s.CMD[cur()] ? cur() : s.CMDS[0].id;
    const i = inspected();
    let target = i && s.F[i] ? i : null;
    if (focusChange && d) {
      const first = d.impact.find((x) => x.kind !== "new") || d.impact[0];
      if (first) {
        c = first.c.id;
        target = first.via;
      }
    }
    if (!target || !s.F[target]) target = s.CMD[c].root;
    batch(() => {
      setSnap(s);
      setDiff(d);
      setCur(c);
      setInspected(target);
    });
    renderTree();
    if (shortest(c).has(target)) reveal(c, target, false);
    else inspect(target);
    if (view() === "graph") renderGraph(false);
  }
  async function loadFirst(help, warm) {
    const { atlas } = ctx();
    let d = null, s;
    if (diffOn()) {
      const made = help ? help.diff(hb(), hh()).catch(() => void 0) : void 0;
      s = atlas.merged(hb(), hh());
      warm(s);
      d = atlas.diff(hb(), hh(), { json: await made, U: s });
    } else {
      s = atlas.snapshot(hh());
      warm(s);
    }
    if (help) help.close();
    batch(() => {
      setSnap(s);
      setDiff(d);
      setCur(s.CMD[cur()] ? cur() : s.CMDS[0].id);
    });
  }
  function chooseCommit(i) {
    batch(() => {
      if (i === 0) {
        setDiffOn(false);
        setHh(0);
      } else {
        setDiffOn(true);
        setHb(i - 1);
        setHh(i);
      }
    });
    refreshAll(true);
  }
  function toggleDiff() {
    batch(() => {
      setDiffOn(!diffOn());
      if (diffOn() && hh() === 0) setHh(1);
      if (diffOn() && hb() >= hh()) setHb(hh() - 1);
    });
    refreshAll(diffOn());
  }
  function chooseBase(v) {
    batch(() => {
      setHb(v);
      if (hb() >= hh()) setHh(hb() + 1);
    });
    refreshAll(true);
  }
  function chooseHead(v) {
    batch(() => {
      setHh(v);
      if (hb() >= hh()) setHb(hh() - 1);
    });
    refreshAll(true);
  }
  function revealImpact(cmdId, id) {
    reveal(cmdId, id, false);
    setView("graph", "cmd");
  }
  function copyCommand(btn) {
    const pre = $2("#ncmd"), txt = pre.textContent || "", sel = () => {
      getSelection()?.selectAllChildren(pre);
    };
    try {
      navigator.clipboard.writeText(txt).then(() => {
        btn.textContent = "복사됨";
        setTimeout(() => {
          btn.textContent = "복사";
        }, 1400);
      }, sel);
    } catch {
      sel();
    }
  }

  // src/app/panels.tsx
  var _tmpl$5 = /* @__PURE__ */ template(`<span>`);
  var _tmpl$22 = /* @__PURE__ */ template(`<p class=empty>맞는 커맨드가 없습니다.`);
  var _tmpl$32 = /* @__PURE__ */ template(`<div class=grp><div class=label><span></span><span>`);
  var _tmpl$42 = /* @__PURE__ */ template(`<button class=cmd><span></span><span class=p></span><span class=m> · 함수 <!>개 · 최대 <!>촌`);
  var _tmpl$52 = /* @__PURE__ */ template(`<div class=ctitle><span></span><h1>`);
  var _tmpl$6 = /* @__PURE__ */ template(`<div class=cdesc>`);
  var _tmpl$7 = /* @__PURE__ */ template(`<div class=cmeta><span>등록 위치 <span class=mono></span></span><span>핸들러 <span class=mono>`);
  var _tmpl$8 = /* @__PURE__ */ template(`<div class=cmeta><span>도달하는 함수 <b></b>개</span><span>거치는 crate <b></b>개</span><span>비동기·네트워크 경계 <b></b>곳`);
  var _tmpl$9 = /* @__PURE__ */ template(`<div class=crates>`);
  var _tmpl$0 = /* @__PURE__ */ template(`<div class=cimpact>이번 비교의 영향: <b>`);
  var _tmpl$1 = /* @__PURE__ */ template(`<section><span class=label>이번 비교에서 바뀐 코드 <span></span></span><div class=codecap><span>:</span><span></span></div><pre class="code codediff">`);
  var _tmpl$10 = /* @__PURE__ */ template(`<p class=explain>`);
  var _tmpl$11 = /* @__PURE__ */ template(`<span class=label>이 함수에 닿는 테스트 `);
  var _tmpl$12 = /* @__PURE__ */ template(`<div class=tlist>`);
  var _tmpl$13 = /* @__PURE__ */ template(`<button><span>`);
  var _tmpl$14 = /* @__PURE__ */ template(`<section><span class=label>선택한 함수</span><h2></h2><span class=loc>:</span><div></div><p>`);
  var _tmpl$15 = /* @__PURE__ */ template(`<section><span class=label>커맨드와의 촌수</span><p class=explain>촌수는 커맨드 핸들러를 1촌으로 두고 가장 짧은 호출 경로의 단계 수입니다. 간접은 채널, 별도 태스크, 네트워크를 한 번 이상 건넌다는 뜻입니다.`);
  var _tmpl$16 = /* @__PURE__ */ template(`<section><span class=label> 에서 오는 경로`);
  var _tmpl$17 = /* @__PURE__ */ template(`<section><span class=label>호출하는 곳 </span><div class=links></div><span class=label>호출하는 대상 </span><div class=links>`);
  var _tmpl$18 = /* @__PURE__ */ template(`<section><span class=label>코드`);
  var _tmpl$19 = /* @__PURE__ */ template(`<p class=note>`);
  var _tmpl$20 = /* @__PURE__ */ template(`<div class=kin>`);
  var _tmpl$21 = /* @__PURE__ */ template(`<button><span class=c><span></span><span></span></span><span class=chon><small>촌`);
  var _tmpl$222 = /* @__PURE__ */ template(`<span class="dir i">간접 · `);
  var _tmpl$23 = /* @__PURE__ */ template(`<span class="dir d">직접`);
  var _tmpl$24 = /* @__PURE__ */ template(`<p class=empty>어느 외부 커맨드에서도 호출 경로가 없습니다.`);
  var _tmpl$25 = /* @__PURE__ */ template(`<details class=unreach><summary>호출 경로가 없는 커맨드 <!>개</summary><p>`);
  var _tmpl$26 = /* @__PURE__ */ template(`<div class=trail>`);
  var _tmpl$27 = /* @__PURE__ */ template(`<button>`);
  var _tmpl$28 = /* @__PURE__ */ template(`<p class=empty>현재 커맨드에서는 이 함수에 닿지 않습니다.`);
  var _tmpl$29 = /* @__PURE__ */ template(`<span class=empty>없음. 외부 커맨드의 핸들러입니다.`);
  var _tmpl$30 = /* @__PURE__ */ template(`<span class=empty>없음`);
  var _tmpl$31 = /* @__PURE__ */ template(`<header><span>"<!>" 결과 <!>개</span><button id=rclose>닫기`);
  var _tmpl$322 = /* @__PURE__ */ template(`<p class=explain style="padding:8px 6px 2px">목업은 키워드 일치로 순위를 매깁니다. 실제 제품은 함수 요약과 예상 질문의 임베딩 검색 뒤에 리랭킹합니다.`);
  var _tmpl$33 = /* @__PURE__ */ template(`<button class=res><span class=n></span><span class=bar title=관련도><i></i></span><span class=s></span><span class=w>`);
  var _tmpl$34 = /* @__PURE__ */ template(`<p class=empty>맞는 코드를 찾지 못했습니다. 다른 말로 물어보세요.`);
  var _tmpl$35 = /* @__PURE__ */ template(`<li><button><span class=dot></span><span class=tb><span class=l1><span class=sha></span></span><span class=t>`);
  var _tmpl$36 = /* @__PURE__ */ template(`<span class="vchip v-base">릴리스`);
  var _tmpl$37 = /* @__PURE__ */ template(`<span class=role>`);
  var _tmpl$38 = /* @__PURE__ */ template(`<p class=iempty>비교가 꺼져 있습니다. 위쪽 히스토리에서 커밋을 누르거나 비교를 켜면 바뀐 함수, 영향받는 커맨드, 다시 돌릴 테스트가 여기에 나옵니다.`);
  var _tmpl$39 = /* @__PURE__ */ template(`<div class=ihead><span class=label></span><h2></h2><span class=range>`);
  var _tmpl$40 = /* @__PURE__ */ template(`<div><span class=label>PR 단계 테스트 판정</span><h3></h3><p></p><div class=vstats><span>바뀐 함수 <b></b>개 (추가 <!>, 수정 <!>, 삭제 <!>)</span><span>호출 관계 <b>+<!> −</b></span><span>영향받는 커맨드 <b></b> / </span><span>실행할 테스트 <b></b> / `);
  var _tmpl$41 = /* @__PURE__ */ template(`<section class=isec><span class=label>영향받는 외부 커맨드 `);
  var _tmpl$422 = /* @__PURE__ */ template(`<p class=iempty>바뀐 Rust 함수가 없어서 호출 그래프로는 영향받는 커맨드를 찾지 못했습니다.`);
  var _tmpl$43 = /* @__PURE__ */ template(`<div class=irow><span class=c><span></span><span></span></span><span class=chon><small>촌</small></span><div class=why><span></span><div class=ipath></div><span class=ifoot>`);
  var _tmpl$44 = /* @__PURE__ */ template(`<section class=isec><span class=label>다시 돌릴 테스트 </span><div class=cmdline><pre id=ncmd></pre><button id=ncopy>복사`);
  var _tmpl$45 = /* @__PURE__ */ template(`<section class=isec><span class=label>판정 규칙</span><ul class=rules>`);
  var _tmpl$46 = /* @__PURE__ */ template(`<section class=isec><span class=label>바뀐 파일과 함수</span><div class=flist>`);
  var _tmpl$47 = /* @__PURE__ */ template(`<p class=ifoot>머지 후에는 전체 CI를 한 번 더 돌립니다. 거기서 실패한 테스트가 이 선택에서 빠져 있었다면 놓침으로 기록하고, 원인을 판정 규칙에 더합니다.`);
  var _tmpl$48 = /* @__PURE__ */ template(`<div class=twrap><table class=ttable><thead><tr><th>테스트</th><th>종류</th><th>고른 이유</th></tr></thead><tbody>`);
  var _tmpl$49 = /* @__PURE__ */ template(`<tr><td class=n></td><td class=k></td><td>`);
  var _tmpl$50 = /* @__PURE__ */ template(`<p class=iempty>바뀐 함수에 닿는 테스트가 없습니다.`);
  var _tmpl$51 = /* @__PURE__ */ template(`<p class=ifoot>PR 단계에서는 테스트 <!>개를 모두 돌립니다.`);
  var _tmpl$522 = /* @__PURE__ */ template(`<details class=unreach><summary>이번에 건너뛰는 테스트 <!>개</summary><p class=mono>`);
  var _tmpl$53 = /* @__PURE__ */ template(`<li><span class=st></span><b></b><span class=dt>`);
  var _tmpl$54 = /* @__PURE__ */ template(`<span class=f><span class=p></span><span class=pa>+</span><span class=pd>−`);
  var _tmpl$55 = /* @__PURE__ */ template(`<span class="mono hnote">`);
  var _tmpl$56 = /* @__PURE__ */ template(`<div class=fnchips>`);
  var _tmpl$57 = /* @__PURE__ */ template(`<p class=iempty>바뀐 Rust 함수가 없습니다. 바뀐 것은 의존성 잠금 파일뿐입니다.`);
  function ImpactBadge(p) {
    const x = impactOf(p.c.id);
    return x ? (() => {
      var _el$ = _tmpl$5();
      insert(_el$, (() => {
        var _c$ = memo(() => x.kind === "new");
        return () => _c$() ? "새 커맨드" : "영향 " + x.d + "촌 · " + KIND_LABEL[x.kind];
      })());
      createRenderEffect(() => className(_el$, "ib k-" + x.kind));
      return _el$;
    })() : null;
  }
  var CATALOG_FIRST = 32;
  var CATALOG_STEP = 64;
  function catalogGroups(S, filter2) {
    const f = filter2.trim().toLowerCase(), groups = /* @__PURE__ */ new Map();
    for (const c of S.CMDS) {
      if (f && !(c.verb + " " + c.label + " " + c.desc).toLowerCase().includes(f)) continue;
      let g = groups.get(c.g);
      if (!g) groups.set(c.g, g = []);
      g.push(c);
    }
    return [...groups];
  }
  var catalogTop = (S) => catalogGroups(S, "").flatMap(([, cs]) => cs).slice(0, CATALOG_FIRST).map((c) => c.id);
  function Catalog() {
    return memo(() => {
      const S = snap(), list = catalogGroups(S, filter());
      if (!list.length) return _tmpl$22();
      const order = list.flatMap(([, cs]) => cs), place = new Map(order.map((c, i) => [c, i]));
      const shown = progressive(order.length, CATALOG_FIRST, CATALOG_STEP), drawn = (c) => place.get(c) < shown();
      const stats = createMemo(() => ENG.cmdStats(S, order.slice(0, shown()).map((c) => c.id)));
      return createComponent(For, {
        get each() {
          return list.filter(([, cs]) => drawn(cs[0]));
        },
        children: ([g, cs]) => (() => {
          var _el$3 = _tmpl$32(), _el$4 = _el$3.firstChild, _el$5 = _el$4.firstChild, _el$6 = _el$5.nextSibling;
          insert(_el$5, g);
          insert(_el$6, () => cs.length);
          insert(_el$3, createComponent(For, {
            get each() {
              return cs.filter(drawn);
            },
            children: (c) => {
              const s = stats().get(c.id);
              return (() => {
                var _el$7 = _tmpl$42(), _el$8 = _el$7.firstChild, _el$9 = _el$8.nextSibling, _el$0 = _el$9.nextSibling, _el$1 = _el$0.firstChild, _el$12 = _el$1.nextSibling, _el$10 = _el$12.nextSibling, _el$13 = _el$10.nextSibling, _el$11 = _el$13.nextSibling;
                _el$7.$$click = () => selectCmd(c.id);
                insert(_el$8, () => c.verb);
                insert(_el$9, () => c.label);
                insert(_el$0, () => c.desc, _el$1);
                insert(_el$0, () => s.n, _el$12);
                insert(_el$0, () => s.far, _el$13);
                insert(_el$7, createComponent(ImpactBadge, {
                  c
                }), null);
                createRenderEffect((_p$) => {
                  var _v$ = c.id, _v$2 = c.id === cur() ? "true" : "false", _v$3 = "verb " + c.verb;
                  _v$ !== _p$.e && setAttribute(_el$7, "data-cmd", _p$.e = _v$);
                  _v$2 !== _p$.t && setAttribute(_el$7, "aria-current", _p$.t = _v$2);
                  _v$3 !== _p$.a && className(_el$8, _p$.a = _v$3);
                  return _p$;
                }, {
                  e: void 0,
                  t: void 0,
                  a: void 0
                });
                return _el$7;
              })();
            }
          }), null);
          return _el$3;
        })()
      });
    });
  }
  function Head() {
    return memo(() => {
      const S = snap(), c = S.CMD[cur()], sm = ENG.summary(S, c.id), byCrate = Object.fromEntries(sm.crates), bounds = sm.bounds;
      const reached = ENG.cmdStats(S, [c.id]).get(c.id);
      const x = impactOf(c.id);
      return [(() => {
        var _el$14 = _tmpl$52(), _el$15 = _el$14.firstChild, _el$16 = _el$15.nextSibling;
        insert(_el$15, () => c.verb);
        insert(_el$16, () => c.label);
        createRenderEffect(() => className(_el$15, "verb " + c.verb));
        return _el$14;
      })(), (() => {
        var _el$17 = _tmpl$6();
        insert(_el$17, () => c.desc);
        return _el$17;
      })(), x ? (() => {
        var _el$36 = _tmpl$0(), _el$37 = _el$36.firstChild, _el$38 = _el$37.nextSibling;
        insert(_el$38, (() => {
          var _c$2 = memo(() => x.kind === "new");
          return () => _c$2() ? "새로 추가된 커맨드" : x.d + "촌 " + KIND_LABEL[x.kind];
        })());
        insert(_el$36, (() => {
          var _c$3 = memo(() => x.kind === "new");
          return () => _c$3() ? "" : ", " + S.F[x.via].name + " 경유";
        })(), null);
        return _el$36;
      })() : null, (() => {
        var _el$18 = _tmpl$7(), _el$19 = _el$18.firstChild, _el$20 = _el$19.firstChild, _el$21 = _el$20.nextSibling, _el$22 = _el$19.nextSibling, _el$23 = _el$22.firstChild, _el$24 = _el$23.nextSibling;
        insert(_el$21, () => c.reg);
        insert(_el$24, () => S.F[c.root].name);
        return _el$18;
      })(), (() => {
        var _el$25 = _tmpl$8(), _el$26 = _el$25.firstChild, _el$27 = _el$26.firstChild, _el$28 = _el$27.nextSibling, _el$29 = _el$26.nextSibling, _el$30 = _el$29.firstChild, _el$31 = _el$30.nextSibling, _el$32 = _el$29.nextSibling, _el$33 = _el$32.firstChild, _el$34 = _el$33.nextSibling;
        insert(_el$28, () => reached.n);
        insert(_el$31, () => Object.keys(byCrate).length);
        insert(_el$34, bounds);
        return _el$25;
      })(), (() => {
        var _el$35 = _tmpl$9();
        insert(_el$35, () => Object.entries(byCrate).sort((a, b) => b[1] - a[1]).map(([cr, n]) => createComponent(CrateChip, {
          cr,
          n
        })));
        return _el$35;
      })()];
    });
  }
  function touchedBy(id) {
    const D = diff();
    if (!D) return [];
    return ctx().atlas.touched(D.bi, D.hi, id).map((k) => ctx().COMMITS[k]);
  }
  function DiffSection(p) {
    const D = diff(), f = p.f;
    if (!D || !f.d) return null;
    const S = snap(), ops = ENG.fnOps(f);
    const lines = ops.map(([op, l, i, j]) => '<span class="ln' + (op === "+" ? " a" : op === "-" ? " r" : "") + '" data-n="' + (f.line + (j !== null ? j : i)) + '">' + (hl(l) || " ") + "</span>").join("");
    const by = touchedBy(f.id).map((c) => c.sha + " " + c.title).join(", ");
    const entries = [...new Set(D.tests.flatMap((t) => t.entry.filter((en) => S.F[en])))];
    const hit = ENG.reaching(S, f.id, entries), reaches = new Map(entries.map((en, i) => [en, hit[i]]));
    const tests = D.tests.filter((t) => t.entry.some((en) => reaches.get(en)));
    return (() => {
      var _el$39 = _tmpl$1(), _el$40 = _el$39.firstChild, _el$41 = _el$40.firstChild, _el$42 = _el$41.nextSibling, _el$43 = _el$40.nextSibling, _el$44 = _el$43.firstChild, _el$45 = _el$44.firstChild, _el$46 = _el$44.nextSibling, _el$47 = _el$43.nextSibling;
      insert(_el$42, () => dlabel(f.d));
      insert(_el$39, by ? (() => {
        var _el$48 = _tmpl$10();
        insert(_el$48, by);
        return _el$48;
      })() : null, _el$43);
      insert(_el$44, () => f.file, _el$45);
      insert(_el$44, () => f.line, null);
      insert(_el$46, (() => {
        var _c$4 = memo(() => f.d === "mod");
        return () => _c$4() ? "+" + ops.filter((o) => o[0] === "+").length + " −" + ops.filter((o) => o[0] === "-").length : dlabel(f.d);
      })());
      _el$47.innerHTML = lines;
      insert(_el$39, (() => {
        var _c$5 = memo(() => !!tests.length);
        return () => _c$5() ? [(() => {
          var _el$49 = _tmpl$11(), _el$50 = _el$49.firstChild;
          insert(_el$49, () => tests.length, null);
          return _el$49;
        })(), (() => {
          var _el$51 = _tmpl$12();
          insert(_el$51, () => tests.map((t) => (() => {
            var _el$52 = _tmpl$5();
            insert(_el$52, () => t.name);
            return _el$52;
          })()));
          return _el$51;
        })()] : null;
      })(), null);
      createRenderEffect(() => className(_el$42, "dchip d-" + f.d));
      return _el$39;
    })();
  }
  function Inspector() {
    return memo(() => {
      const id = inspected();
      if (!id) return null;
      const S = snap(), F = S.F, f = F[id], kin = kinship(id), reach = new Set(kin.map((k) => k.c.id));
      const un = S.CMDS.filter((c) => !reach.has(c.id)), c0 = S.CMD[cur()], p = pathTo(c0.id, id);
      const callers = callersOf(id), callees = S.E[id] || [];
      const link = (x, e) => (() => {
        var _el$53 = _tmpl$13(), _el$54 = _el$53.firstChild;
        _el$53.$$click = () => inspectLink(x);
        setAttribute(_el$53, "data-inspect", x);
        insert(_el$53, createComponent(EkTag, {
          e
        }), _el$54);
        insert(_el$54, () => F[x].name);
        return _el$53;
      })();
      return [(() => {
        var _el$55 = _tmpl$14(), _el$56 = _el$55.firstChild, _el$57 = _el$56.nextSibling, _el$58 = _el$57.nextSibling, _el$59 = _el$58.firstChild, _el$60 = _el$58.nextSibling, _el$61 = _el$60.nextSibling;
        insert(_el$57, () => f.name);
        insert(_el$58, () => f.file, _el$59);
        insert(_el$58, () => f.line, null);
        insert(_el$60, createComponent(CrateChip, {
          get cr() {
            return f.cr;
          }
        }));
        insert(_el$61, () => f.sum);
        insert(_el$55, (() => {
          var _c$6 = memo(() => !!f.note);
          return () => _c$6() ? (() => {
            var _el$77 = _tmpl$19();
            insert(_el$77, () => f.note);
            return _el$77;
          })() : null;
        })(), null);
        return _el$55;
      })(), createComponent(DiffSection, {
        f
      }), (() => {
        var _el$62 = _tmpl$15(), _el$63 = _el$62.firstChild, _el$64 = _el$63.nextSibling;
        insert(_el$62, (() => {
          var _c$7 = memo(() => !!kin.length);
          return () => _c$7() ? (() => {
            var _el$78 = _tmpl$20();
            insert(_el$78, () => kin.map((k) => (() => {
              var _el$79 = _tmpl$21(), _el$80 = _el$79.firstChild, _el$81 = _el$80.firstChild, _el$82 = _el$81.nextSibling, _el$83 = _el$80.nextSibling, _el$84 = _el$83.firstChild;
              _el$79.$$click = () => {
                reveal(k.c.id, id, true);
                focusIfGraph();
              };
              insert(_el$81, () => k.c.verb);
              insert(_el$82, () => k.c.label);
              insert(_el$83, () => k.d, _el$84);
              insert(_el$79, (() => {
                var _c$1 = memo(() => !!k.ind);
                return () => _c$1() ? (() => {
                  var _el$85 = _tmpl$222(), _el$86 = _el$85.firstChild;
                  insert(_el$85, () => k.via.join(", "), null);
                  return _el$85;
                })() : _tmpl$23();
              })(), null);
              createRenderEffect((_p$) => {
                var _v$4 = k.c.id, _v$5 = "verb " + k.c.verb;
                _v$4 !== _p$.e && setAttribute(_el$79, "data-reveal", _p$.e = _v$4);
                _v$5 !== _p$.t && className(_el$81, _p$.t = _v$5);
                return _p$;
              }, {
                e: void 0,
                t: void 0
              });
              return _el$79;
            })()));
            return _el$78;
          })() : _tmpl$24();
        })(), _el$64);
        insert(_el$62, (() => {
          var _c$8 = memo(() => !!un.length);
          return () => _c$8() ? (() => {
            var _el$89 = _tmpl$25(), _el$90 = _el$89.firstChild, _el$91 = _el$90.firstChild, _el$93 = _el$91.nextSibling, _el$92 = _el$93.nextSibling, _el$94 = _el$90.nextSibling;
            insert(_el$90, () => un.length, _el$93);
            insert(_el$94, () => un.map((c) => c.verb + " " + c.label).join(", "));
            return _el$89;
          })() : null;
        })(), null);
        return _el$62;
      })(), (() => {
        var _el$65 = _tmpl$16(), _el$66 = _el$65.firstChild, _el$67 = _el$66.firstChild;
        insert(_el$66, () => c0.verb + " " + c0.label, _el$67);
        insert(_el$65, p ? (() => {
          var _el$95 = _tmpl$26();
          insert(_el$95, () => p.map((s, i) => {
            const ind = !!(s.e && ENG.INDIRECT.has(s.e.k));
            return [i ? (() => {
              var _el$97 = _tmpl$5();
              className(_el$97, "arr" + (ind ? " ind" : ""));
              insert(_el$97, (() => {
                var _c$10 = memo(() => !!(ind && s.e));
                return () => _c$10() ? s.e.via : "→";
              })());
              return _el$97;
            })() : null, (() => {
              var _el$96 = _tmpl$27();
              _el$96.$$click = () => {
                reveal(cur(), s.id, true);
                focusIfGraph();
              };
              insert(_el$96, () => F[s.id].name);
              createRenderEffect(() => setAttribute(_el$96, "data-go", s.id));
              return _el$96;
            })()];
          }));
          return _el$95;
        })() : _tmpl$28(), null);
        return _el$65;
      })(), (() => {
        var _el$68 = _tmpl$17(), _el$69 = _el$68.firstChild, _el$70 = _el$69.firstChild, _el$71 = _el$69.nextSibling, _el$72 = _el$71.nextSibling, _el$73 = _el$72.firstChild, _el$74 = _el$72.nextSibling;
        insert(_el$69, () => callers.length, null);
        insert(_el$71, (() => {
          var _c$9 = memo(() => !!callers.length);
          return () => _c$9() ? callers.map((c) => link(c.id, c.e)) : _tmpl$29();
        })());
        insert(_el$72, () => callees.length, null);
        insert(_el$74, (() => {
          var _c$0 = memo(() => !!callees.length);
          return () => _c$0() ? callees.map((e) => link(e.to, e)) : _tmpl$30();
        })());
        return _el$68;
      })(), (() => {
        var _el$75 = _tmpl$18(), _el$76 = _el$75.firstChild;
        insert(_el$75, createComponent(CodeBlock, {
          f
        }), null);
        return _el$75;
      })()];
    });
  }
  function Results() {
    return memo(() => {
      const r = results();
      if (!r) return null;
      const top = r.rows.length ? r.rows[0].s : 1;
      return [(() => {
        var _el$101 = _tmpl$31(), _el$102 = _el$101.firstChild, _el$103 = _el$102.firstChild, _el$106 = _el$103.nextSibling, _el$104 = _el$106.nextSibling, _el$107 = _el$104.nextSibling, _el$105 = _el$107.nextSibling, _el$108 = _el$102.nextSibling;
        insert(_el$102, () => r.q, _el$106);
        insert(_el$102, () => r.rows.length, _el$107);
        _el$108.$$click = () => setResultsOpen(false);
        return _el$101;
      })(), memo(() => memo(() => !!r.rows.length)() ? r.rows.map(({
        f,
        s,
        n
      }) => (() => {
        var _el$110 = _tmpl$33(), _el$111 = _el$110.firstChild, _el$112 = _el$111.nextSibling, _el$113 = _el$112.firstChild, _el$114 = _el$112.nextSibling, _el$115 = _el$114.nextSibling;
        _el$110.$$click = () => revealFromSearch(f.id);
        insert(_el$111, () => f.name);
        insert(_el$114, () => f.sum);
        insert(_el$115, () => n ? "가장 가까운 커맨드 " + n.c.verb + " " + n.c.label + " · " + n.d + "촌" + (n.ind ? " · 간접" : "") : "외부 커맨드와 연결 없음");
        createRenderEffect((_p$) => {
          var _v$6 = f.id, _v$7 = "width:" + Math.round(s / top * 100) + "%";
          _v$6 !== _p$.e && setAttribute(_el$110, "data-hit", _p$.e = _v$6);
          _p$.t = style(_el$113, _v$7, _p$.t);
          return _p$;
        }, {
          e: void 0,
          t: void 0
        });
        return _el$110;
      })()) : _tmpl$34()), _tmpl$322()];
    });
  }
  function Timeline() {
    return memo(() => {
      const {
        COMMITS,
        PER_COMMIT
      } = ctx(), on = diffOn(), B = hb(), Hd = hh();
      return COMMITS.map((c, i) => {
        const inR = on && i > B && i <= Hd, role = on ? i === B ? "기준" : i === Hd ? "비교" : "" : i === Hd ? "보는 중" : "";
        const cls = "tc" + (on && i === B ? " base" : "") + (i === Hd ? " head" : "") + (inR ? " in" : "");
        const v = PER_COMMIT[i];
        const seg = on && i >= B && i < Hd;
        return (() => {
          var _el$117 = _tmpl$35(), _el$118 = _el$117.firstChild, _el$119 = _el$118.firstChild, _el$120 = _el$119.nextSibling, _el$121 = _el$120.firstChild, _el$122 = _el$121.firstChild, _el$123 = _el$121.nextSibling;
          className(_el$117, seg ? "inr" : "");
          _el$118.$$click = () => chooseCommit(i);
          className(_el$118, cls);
          setAttribute(_el$118, "data-commit", i);
          setAttribute(_el$118, "aria-pressed", i === Hd ? "true" : "false");
          insert(_el$122, () => c.sha);
          insert(_el$121, (() => {
            var _c$11 = memo(() => !!(c.base || !v));
            return () => _c$11() ? _tmpl$36() : (() => {
              var _el$125 = _tmpl$5();
              className(_el$125, "vchip v-" + v);
              insert(_el$125, () => VERDICT[v][0]);
              return _el$125;
            })();
          })(), null);
          insert(_el$121, role ? (() => {
            var _el$126 = _tmpl$37();
            insert(_el$126, role);
            return _el$126;
          })() : null, null);
          insert(_el$123, () => c.title);
          createRenderEffect(() => setAttribute(_el$118, "title", c.sha + (c.pr ? " · PR #" + c.pr : "") + " · " + c.when + " · " + c.title));
          return _el$117;
        })();
      });
    });
  }
  function nextestCmd() {
    const D = diff();
    if (!D) return "";
    if (D.verdict === "full") return "cargo nextest run --workspace";
    const parts = D.tests.map((t) => "test(=" + t.name + ")");
    if (D.verdict === "widen" && D.hubCrates.length) parts.unshift(...D.hubCrates.map((c) => "rdeps(" + c + ")"));
    if (!parts.length) return "# 선택된 테스트 없음";
    return "cargo nextest run -E '" + parts.join(" |\n  ") + "'";
  }
  var IMPACT_STEP = {
    rows: [12, 100],
    tests: [100, 400]
  };
  function ImpactView() {
    return memo(() => {
      const D = diff();
      if (!D) return _tmpl$38();
      const {
        COMMITS,
        TESTS
      } = ctx(), S = snap(), F = S.F;
      const one = D.hi === D.bi + 1, hc = COMMITS[D.hi], bc = COMMITS[D.bi];
      const total = TESTS.filter((t) => (t.since || 0) <= D.hi).length;
      const fnN = D.n.add + D.n.mod + D.n.del;
      const vd = VERDICT[D.verdict], hit = D.rules.filter((r) => r.hit && r.level !== "info");
      const ch = Object.keys(D.st);
      const shownI = progressive(D.impact.length, IMPACT_STEP.rows[0], IMPACT_STEP.rows[1]);
      return [(() => {
        var _el$128 = _tmpl$39(), _el$129 = _el$128.firstChild, _el$130 = _el$129.nextSibling, _el$131 = _el$130.nextSibling;
        insert(_el$129, () => one ? "커밋 1개" : "커밋 " + (D.hi - D.bi) + "개");
        insert(_el$130, () => one ? hc.title : bc.sha + " 이후 " + (D.hi - D.bi) + "개 커밋");
        insert(_el$131, () => bc.sha + ".." + hc.sha + (one && hc.pr ? " · PR #" + hc.pr : "") + " · " + hc.when + " 머지 · 파일 " + D.files.length + "개");
        return _el$128;
      })(), (() => {
        var _el$132 = _tmpl$40(), _el$133 = _el$132.firstChild, _el$134 = _el$133.nextSibling, _el$135 = _el$134.nextSibling, _el$136 = _el$135.nextSibling, _el$137 = _el$136.firstChild, _el$138 = _el$137.firstChild, _el$139 = _el$138.nextSibling, _el$140 = _el$139.nextSibling, _el$144 = _el$140.nextSibling, _el$141 = _el$144.nextSibling, _el$145 = _el$141.nextSibling, _el$142 = _el$145.nextSibling, _el$146 = _el$142.nextSibling, _el$143 = _el$146.nextSibling, _el$147 = _el$137.nextSibling, _el$148 = _el$147.firstChild, _el$149 = _el$148.nextSibling, _el$150 = _el$149.firstChild, _el$152 = _el$150.nextSibling, _el$151 = _el$152.nextSibling, _el$153 = _el$147.nextSibling, _el$154 = _el$153.firstChild, _el$155 = _el$154.nextSibling, _el$156 = _el$155.nextSibling, _el$157 = _el$153.nextSibling, _el$158 = _el$157.firstChild, _el$159 = _el$158.nextSibling, _el$160 = _el$159.nextSibling;
        insert(_el$134, () => vd[0]);
        insert(_el$135, () => vd[1] + ". " + (hit.length ? "걸린 규칙: " + hit.map((r) => RULE_LABEL[r.id]).join(", ") + "." : "걸린 규칙이 없습니다."));
        insert(_el$139, fnN);
        insert(_el$137, () => D.n.add, _el$144);
        insert(_el$137, () => D.n.mod, _el$145);
        insert(_el$137, () => D.n.del, _el$146);
        insert(_el$149, () => D.eAdd, _el$152);
        insert(_el$149, () => D.eDel, null);
        insert(_el$155, () => D.impact.length);
        insert(_el$153, () => S.CMDS.length, null);
        insert(_el$159, (() => {
          var _c$12 = memo(() => D.verdict === "full");
          return () => _c$12() ? total : D.tests.length;
        })());
        insert(_el$157, total, null);
        insert(_el$157, () => D.verdict === "widen" && D.hubCrates.length ? " + crate 범위" : "", null);
        createRenderEffect(() => className(_el$132, "verdict v-" + D.verdict));
        return _el$132;
      })(), (() => {
        var _el$161 = _tmpl$41(), _el$162 = _el$161.firstChild, _el$163 = _el$162.firstChild;
        insert(_el$162, () => D.impact.length, null);
        insert(_el$161, (() => {
          var _c$13 = memo(() => !!D.impact.length);
          return () => _c$13() ? null : (() => {
            var _el$164 = _tmpl$422(), _el$165 = _el$164.firstChild;
            insert(_el$164, () => D.verdict === "full" ? " 그래서 아래 규칙에 따라 전체 테스트를 돌립니다." : "", null);
            return _el$164;
          })();
        })(), null);
        insert(_el$161, createComponent(For, {
          get each() {
            return D.impact.slice(0, shownI());
          },
          children: (x) => {
            const why = x.kind === "new" ? "이 비교에서 새로 등록된 커맨드입니다. 등록 위치 " + x.c.reg : x.kind === "data" ? F[x.via].name + "까지는 호출로 닿고, 거기서부터는 " + (x.group ? x.group.label : "") + "으로 바뀐 코드와 이어집니다. 호출 경로에는 나타나지 않는 결합입니다." : "바뀐 함수 " + F[x.via].name + (x.kind === "ind" ? "까지 채널이나 네트워크를 건너 닿습니다." : "까지 호출로 바로 닿습니다.");
            return (() => {
              var _el$166 = _tmpl$43(), _el$167 = _el$166.firstChild, _el$168 = _el$167.firstChild, _el$169 = _el$168.nextSibling, _el$170 = _el$167.nextSibling, _el$171 = _el$170.firstChild, _el$172 = _el$170.nextSibling, _el$173 = _el$172.firstChild, _el$174 = _el$173.nextSibling, _el$175 = _el$174.nextSibling;
              insert(_el$168, () => x.c.verb);
              insert(_el$169, () => x.c.label);
              insert(_el$170, () => x.d, _el$171);
              insert(_el$173, () => KIND_LABEL[x.kind]);
              insert(_el$174, () => x.ids.map((id, i) => {
                const e = x.edges[i - 1], ind = !!(e && ENG.INDIRECT.has(e.k));
                return [i ? (() => {
                  var _el$177 = _tmpl$5();
                  className(_el$177, "arr" + (ind ? " ind" : ""));
                  insert(_el$177, () => ind ? e.via : "→");
                  return _el$177;
                })() : null, (() => {
                  var _el$176 = _tmpl$27();
                  _el$176.$$click = () => revealImpact(x.c.id, id);
                  insert(_el$176, () => F[id].name);
                  createRenderEffect((_p$) => {
                    var _v$0 = x.c.id + "|" + id, _v$1 = i === x.ids.length - 1 ? "hitfn" : void 0;
                    _v$0 !== _p$.e && setAttribute(_el$176, "data-ireveal", _p$.e = _v$0);
                    _v$1 !== _p$.t && className(_el$176, _p$.t = _v$1);
                    return _p$;
                  }, {
                    e: void 0,
                    t: void 0
                  });
                  return _el$176;
                })()];
              }));
              insert(_el$175, why);
              createRenderEffect((_p$) => {
                var _v$8 = "verb " + x.c.verb, _v$9 = "kchip k-" + x.kind;
                _v$8 !== _p$.e && className(_el$168, _p$.e = _v$8);
                _v$9 !== _p$.t && className(_el$173, _p$.t = _v$9);
                return _p$;
              }, {
                e: void 0,
                t: void 0
              });
              return _el$166;
            })();
          }
        }), null);
        return _el$161;
      })(), memo(() => memo(() => shownI() < D.impact.length)() ? null : (() => {
        const shownT = progressive(D.tests.length, IMPACT_STEP.tests[0], IMPACT_STEP.tests[1]);
        return [(() => {
          var _el$178 = _tmpl$44(), _el$179 = _el$178.firstChild, _el$180 = _el$179.firstChild, _el$181 = _el$179.nextSibling, _el$182 = _el$181.firstChild, _el$183 = _el$182.nextSibling;
          insert(_el$179, (() => {
            var _c$14 = memo(() => D.verdict === "full");
            return () => _c$14() ? "(전체 실행. 아래는 그래프로 고른 결과로, 참고용)" : D.tests.length + "개";
          })(), null);
          insert(_el$178, (() => {
            var _c$15 = memo(() => !!D.tests.length);
            return () => _c$15() ? (() => {
              var _el$191 = _tmpl$48(), _el$192 = _el$191.firstChild, _el$193 = _el$192.firstChild, _el$194 = _el$193.nextSibling;
              insert(_el$194, createComponent(For, {
                get each() {
                  return D.tests.slice(0, shownT());
                },
                children: (t) => (() => {
                  var _el$195 = _tmpl$49(), _el$196 = _el$195.firstChild, _el$197 = _el$196.nextSibling, _el$198 = _el$197.nextSibling;
                  insert(_el$196, () => t.name);
                  insert(_el$197, () => t.kind);
                  insert(_el$198, () => reasonText(t.reason));
                  createRenderEffect(() => className(_el$198, "r" + (t.reason.kind === "data" ? " data" : "")));
                  return _el$195;
                })()
              }));
              return _el$191;
            })() : _tmpl$50();
          })(), _el$181);
          insert(_el$178, (() => {
            var _c$16 = memo(() => D.verdict === "full");
            return () => _c$16() ? (() => {
              var _el$200 = _tmpl$51(), _el$201 = _el$200.firstChild, _el$203 = _el$201.nextSibling, _el$202 = _el$203.nextSibling;
              insert(_el$200, total, _el$203);
              return _el$200;
            })() : memo(() => !!D.skipped.length)() ? (() => {
              var _el$204 = _tmpl$522(), _el$205 = _el$204.firstChild, _el$206 = _el$205.firstChild, _el$208 = _el$206.nextSibling, _el$207 = _el$208.nextSibling, _el$209 = _el$205.nextSibling;
              insert(_el$205, () => D.skipped.length, _el$208);
              insert(_el$209, () => D.skipped.map((t) => t.name).join(", "));
              return _el$204;
            })() : null;
          })(), _el$181);
          insert(_el$182, nextestCmd);
          _el$183.$$click = (ev) => copyCommand(ev.currentTarget);
          return _el$178;
        })(), (() => {
          var _el$184 = _tmpl$45(), _el$185 = _el$184.firstChild, _el$186 = _el$185.nextSibling;
          insert(_el$186, () => D.rules.map((r) => (() => {
            var _el$210 = _tmpl$53(), _el$211 = _el$210.firstChild, _el$212 = _el$211.nextSibling, _el$213 = _el$212.nextSibling;
            insert(_el$211, (() => {
              var _c$18 = memo(() => !!r.hit);
              return () => _c$18() ? memo(() => r.level === "full")() ? "전체 실행" : r.level === "widen" ? "범위 넓힘" : "참고" : "해당 없음";
            })());
            insert(_el$212, () => RULE_LABEL[r.id]);
            insert(_el$213, () => ruleDetail(r));
            createRenderEffect(() => className(_el$210, r.hit ? "hit " + r.level : ""));
            return _el$210;
          })()));
          return _el$184;
        })(), (() => {
          var _el$187 = _tmpl$46(), _el$188 = _el$187.firstChild, _el$189 = _el$188.nextSibling;
          insert(_el$189, () => D.files.map((f) => (() => {
            var _el$214 = _tmpl$54(), _el$215 = _el$214.firstChild, _el$216 = _el$215.nextSibling, _el$217 = _el$216.firstChild, _el$218 = _el$216.nextSibling, _el$219 = _el$218.firstChild;
            insert(_el$215, () => f.path);
            insert(_el$216, () => f.add, null);
            insert(_el$218, () => f.del, null);
            insert(_el$214, one ? null : (() => {
              var _el$220 = _tmpl$55();
              insert(_el$220, () => f.sha);
              return _el$220;
            })(), null);
            return _el$214;
          })()));
          insert(_el$187, (() => {
            var _c$17 = memo(() => !!ch.length);
            return () => _c$17() ? (() => {
              var _el$221 = _tmpl$56();
              insert(_el$221, () => ch.map((id) => (() => {
                var _el$222 = _tmpl$13(), _el$223 = _el$222.firstChild;
                _el$222.$$click = () => inspectLink(id);
                setAttribute(_el$222, "data-inspect", id);
                insert(_el$223, () => DLABEL[D.st[id]]);
                insert(_el$222, () => F[id].name, null);
                createRenderEffect(() => className(_el$223, "dchip d-" + D.st[id]));
                return _el$222;
              })()));
              return _el$221;
            })() : _tmpl$57();
          })(), null);
          return _el$187;
        })(), _tmpl$47()];
      })())];
    });
  }
  delegateEvents(["click"]);

  // src/app/main.tsx
  var _tmpl$58 = /* @__PURE__ */ template(`<button>`);
  var $3 = (s) => document.querySelector(s);
  async function loadEngine() {
    if (ENG.packedEngine) return ENG.packedEngine;
    let bytes;
    if (/^https?:$/.test(location.protocol)) {
      const r = await fetch("dist/atlas.wasm");
      if (!r.ok) throw new Error("dist/atlas.wasm을 읽지 못했습니다 (HTTP " + r.status + "). scripts/build-viewer.sh로 만드세요.");
      bytes = await r.arrayBuffer();
    } else throw new Error("이 파일에는 계산 엔진이 없습니다. viewer/template.html은 그대로 열지 말고 repo-atlas pack으로 만드세요.");
    await ENG.init(bytes);
  }
  async function loadAtlasData() {
    const el = document.getElementById("atlas-data"), raw = el ? (el.textContent || "").trim() : "";
    if (el && el.dataset.encoding === "packed+gzip+base64") {
      const code = document.getElementById("atlas-code");
      if (!code) throw new Error("이 파일에는 코드 본문(atlas-code)이 없습니다. repo-atlas pack으로 다시 만드세요.");
      const packed = ENG.base64Bytes(raw);
      let parts = null;
      return {
        packed,
        gzip: true,
        code: (k) => ENG.base64Bytes((parts || (parts = (code.textContent || "").trim().split(".")))[k])
      };
    }
    if (raw && raw !== "__ATLAS_DATA__") return {
      json: raw
    };
    if (/^https?:$/.test(location.protocol)) {
      const url = new URLSearchParams(location.search).get("data") || "atlas-data.json";
      const r = await fetch(url);
      if (!r.ok) throw new Error(url + "을 읽지 못했습니다 (HTTP " + r.status + ").");
      return {
        json: await r.text()
      };
    }
    throw new Error("이 파일에는 지도 데이터가 없습니다. viewer/template.html은 그대로 열지 말고 repo-atlas pack으로 데이터를 넣어 만드세요.");
  }
  function showLoadError(err) {
    const m = $3("#loadmsg");
    m.textContent = "지도를 열지 못했습니다. " + (err instanceof Error ? err.message : String(err));
    m.hidden = false;
    console.error(err);
  }
  async function startApp(src, help) {
    if (help) await help.started(100);
    if (help && !help.read(src)) help = null;
    const atlas = ENG.load(src), DATA = atlas.DATA, COMMITS = atlas.commits;
    setCtx({
      DATA,
      atlas,
      CR: atlas.crateName,
      CRI: Object.fromEntries(DATA.crates.map((c, i) => [c.id, i % 7 + 1])),
      COMMITS,
      TESTS: atlas.tests,
      COUPLINGS: atlas.couplings,
      POLICY: atlas.policy,
      PER_COMMIT: atlas.verdicts(),
      SAMPLES: DATA.ui && DATA.ui.samples || []
    });
    const H0 = (location.hash || "").slice(1), P = H0.includes("=") ? new URLSearchParams(H0) : null;
    setHh(COMMITS.length - 1);
    setHb(Math.max(0, COMMITS.length - 2));
    setDiffOn(COMMITS.length > 1);
    if (P) {
      const at = (sha) => sha === null ? -1 : COMMITS.findIndex((c) => c.sha === sha);
      const h = at(P.get("h")), b = at(P.get("b"));
      if (h >= 0 && b >= 0 && b < h) {
        setHb(b);
        setHh(h);
        setDiffOn(true);
      } else if (h >= 0 && P.get("b") === null) {
        setHh(h);
        setDiffOn(false);
      }
    }
    const UI0 = DATA.ui || {}, START = UI0.start || {}, pc = P && P.get("c"), pf = P && P.get("f");
    const firstPick = (S) => {
      const C02 = pc && S.CMD[pc] ? pc : START.command && S.CMD[START.command] ? START.command : S.CMDS[0].id;
      const F02 = pf && S.F[pf] ? pf : !pc && START.function && S.F[START.function] ? START.function : S.CMD[C02].root;
      return [C02, F02];
    };
    const warm = (S) => {
      const [C02, F02] = firstPick(S);
      ENG.cmdStats(S, catalogTop(S));
      ENG.summary(S, C02);
      ENG.shortest(S, C02).has(F02);
    };
    await loadFirst(help, warm);
    createRoot(() => {
      render(Catalog, $3("#catalog"));
      render(Head, $3("#chead"));
      render(Inspector, $3("#insp"));
      render(Results, $3("#results"));
      render(Timeline, $3("#timeline"));
      render(ImpactView, $3("#impactview"));
      render(() => createComponent(For, {
        get each() {
          return ctx().SAMPLES;
        },
        children: (s, i) => (() => {
          var _el$ = _tmpl$58();
          _el$.$$click = () => runSearch(s);
          insert(_el$, s);
          createRenderEffect(() => setAttribute(_el$, "data-sample", i()));
          return _el$;
        })()
      }), $3("#samples"));
      createEffect(() => {
        const C2 = ctx().COMMITS, on2 = diffOn(), B = hb(), Hd = hh();
        const opt = (i, sel) => '<option value="' + i + '"' + (sel ? " selected" : "") + ">" + C2[i].sha + " " + esc(C2[i].title) + "</option>";
        const base = $3("#hbase"), head = $3("#hhead"), btn = $3("#hdiff");
        base.innerHTML = C2.map((_, i) => i < C2.length - 1 ? opt(i, i === B) : "").join("");
        head.innerHTML = C2.map((_, i) => i ? opt(i, i === Hd) : "").join("");
        base.disabled = head.disabled = !on2;
        btn.setAttribute("aria-pressed", String(on2));
        btn.textContent = on2 ? "비교 켜짐" : "비교 꺼짐";
        requestAnimationFrame(() => {
          const tl = $3("#timeline"), pressed = tl.querySelector('[aria-pressed="true"]');
          if (pressed && pressed.parentElement && tl.scrollWidth > tl.clientWidth) tl.scrollLeft = pressed.parentElement.offsetLeft - tl.clientWidth / 2 + pressed.offsetWidth / 2;
        });
      });
      createEffect(() => {
        $3("#dlegend").hidden = !diff();
      });
      createEffect(() => {
        $3("#results").hidden = !resultsOpen();
      });
    });
    bindTree(inspect);
    bindGraph(graphPick);
    const on = (id, f) => $3("#" + id).addEventListener("click", f);
    on("d3", () => chooseDepth(3));
    on("dall", () => chooseDepth(99));
    on("d1", () => chooseDepth(1));
    on("vt-tree", () => setView("tree"));
    on("vt-graph", () => setView("graph"));
    on("vt-impact", () => setView("impact"));
    on("gs-cmd", () => setView("graph", "cmd"));
    on("gs-all", () => setView("graph", "all"));
    on("gz-in", () => zoomCenter(1.25));
    on("gz-out", () => zoomCenter(0.8));
    on("gz-fit", fit);
    on("gz-sel", focusSel);
    on("hdiff", toggleDiff);
    $3("#hbase").addEventListener("change", (e) => chooseBase(+e.target.value));
    $3("#hhead").addEventListener("change", (e) => chooseHead(+e.target.value));
    $3("#sform").addEventListener("submit", (ev) => {
      ev.preventDefault();
      const q = $3("#q").value.trim();
      if (q) runSearch(q);
    });
    $3("#cfilter").addEventListener("input", (e) => setFilter(e.target.value));
    $3("#optsum").addEventListener("change", (e) => $3("#tree").classList.toggle("nosum", !e.target.checked));
    $3("#opthub").addEventListener("change", (e) => $3("#tree").classList.toggle("nohub", e.target.checked));
    $3("#gemph").addEventListener("change", (e) => {
      setGEmph(e.target.checked);
      applyHighlight();
    });
    document.addEventListener("click", (ev) => {
      const t = ev.target;
      if (!t.closest("button") && !t.closest(".searchbox")) setResultsOpen(false);
    });
    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") setResultsOpen(false);
    });
    let rzT;
    window.addEventListener("resize", () => {
      clearTimeout(rzT);
      rzT = setTimeout(() => {
        if (view() === "graph") fit();
      }, 150);
    });
    const V0 = P ? P.get("v") || "" : H0, HAS_HIST = COMMITS.length > 1;
    document.title = "Repo Atlas · " + DATA.repo.name;
    $3("#reponame").textContent = DATA.repo.name;
    if (DATA.repo.badge) {
      $3("#badge").textContent = DATA.repo.badge;
      $3("#badge").hidden = false;
    }
    if (UI0.searchPlaceholder) $3("#q").placeholder = UI0.searchPlaceholder;
    if (UI0.catalogNote) {
      $3("#catnote").textContent = UI0.catalogNote;
      $3("#catnote").hidden = false;
    }
    $3("#hist").hidden = !HAS_HIST;
    $3("#vt-impact").hidden = !HAS_HIST;
    const [C0, F0] = firstPick(snap());
    selectCmd(C0, true);
    reveal(C0, F0, false);
    setView(V0 === "tree" ? "tree" : V0 === "graph" || V0 === "graph-all" || !HAS_HIST ? "graph" : "impact", V0 === "graph-all" ? "all" : "cmd");
    window.atlas = {
      DATA,
      computeDiff: (bi, hi) => atlas.diff(bi, hi),
      get D() {
        return diff();
      }
    };
    requestAnimationFrame(() => (document.fonts && document.fonts.ready ? document.fonts.ready : Promise.resolve()).then(() => {
      clearCachedLayouts();
      if (view() === "graph") renderGraph(false);
    }));
  }
  var HELP = ENG.pageHelper;
  Promise.all([loadAtlasData(), loadEngine()]).then(([data]) => startApp(data, HELP)).catch((err) => {
    if (HELP) HELP.close();
    showLoadError(err);
  });
  delegateEvents(["click"]);
})();
