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

  // src/app/i18n.ts
  function initialLang() {
    try {
      const v = localStorage.getItem("repo-atlas-lang");
      if (v === "ko" || v === "en") return v;
    } catch {
    }
    return document.documentElement.lang === "en" ? "en" : "ko";
  }
  var [lang, setLangSignal] = createSignal(initialLang());
  var isEn = () => lang() === "en";
  var tr = (ko, en) => lang() === "en" ? en : ko;
  function toggleLang() {
    const next = lang() === "en" ? "ko" : "en";
    setLangSignal(next);
    document.documentElement.lang = next;
    try {
      localStorage.setItem("repo-atlas-lang", next);
    } catch {
    }
  }

  // src/app/text.ts
  var DLABEL_KO = { add: "추가", mod: "수정", del: "삭제" };
  var DLABEL_EN = { add: "Add", mod: "Mod", del: "Del" };
  var dlabel = (d) => (isEn() ? DLABEL_EN : DLABEL_KO)[d];
  var verdictInfo = (v) => {
    if (v === "select") return [tr("선택 실행", "Targeted"), tr("영향받는 테스트만 돌려도 됩니다", "Run only affected tests")];
    if (v === "widen") return [tr("선택 범위 넓힘", "Widened"), tr("선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다", "Run targeted tests plus rule-widened scope")];
    return [tr("전체 실행 필요", "Full Run"), tr("그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다", "Graph cannot bound impact; run full PR test suite")];
  };
  var kindLabel = (k) => {
    if (k === "dir") return tr("직접", "Direct");
    if (k === "ind") return tr("간접", "Indirect");
    if (k === "data") return tr("데이터 결합", "Data-coupled");
    return tr("새 커맨드", "New cmd");
  };
  var hopLabel = (d) => isEn() ? [String(d), d === 1 ? " hop" : " hops"] : [String(d), "촌"];
  var cFamily = () => {
    const l = ctx().DATA.repo.lang;
    return l === "c" || l === "cpp";
  };
  var unit = () => cFamily() ? tr("타깃", "target") : "crate";
  var langWord = () => {
    const l = ctx().DATA.repo.lang;
    return l === "c" ? "C" : l === "cpp" ? "C++" : "Rust";
  };
  var ruleLabel = (id) => {
    if (id === "deps") return tr("의존성 또는 빌드 파일 변경", "Dependency or build file changed");
    if (id === "coupling") return tr("데이터로 결합된 코드 변경", "Data-coupled code changed");
    if (id === "hub") return tr("공통 유틸 변경", "Shared utility changed");
    if (id === "coverage") return tr("테스트 의존성 분석 공백", "Test coverage analysis gap");
    return cFamily() ? tr("가상 함수 구현체를 거치는 경로", "Path traverses virtual dispatch") : tr("dyn 구현체를 거치는 경로", "Path traverses dyn dispatch");
  };
  function edgeKindLabel(e) {
    if (e.k === "mw") return ["ek-mw", e.via || tr("미들웨어", "Middleware")];
    if (e.k === "dyn") return ["ek-dyn", e.via || (cFamily() ? tr("가상 호출", "Virtual") : tr("dyn 구현체", "dyn impl"))];
    if (e.k === "chan") return ["ek-chan", e.via || tr("채널 ⇢", "Channel ⇢")];
    if (e.k === "spawn") return ["ek-chan", e.via || tr("별도 태스크 ⇢", "Task ⇢")];
    if (e.k === "net") return ["ek-net", e.via || tr("네트워크 ⇢", "Network ⇢")];
  }
  function ekOf(e) {
    if (e.k === "call" && e.conf === "inferred" && e.via) return ["", e.via + tr(" (추론)", " (inferred)")];
    return edgeKindLabel(e);
  }
  var groupOf = (id) => {
    const g = ctx().COUPLINGS.find((x) => x.id === id);
    if (!g) throw new Error("coupling " + id + " not in the data");
    return g;
  };
  function fileEvidence(r, ev) {
    const { POLICY } = ctx();
    if (r.id === "coverage") return [...ev.gaps || [], ...ev.paths || [], ...ev.packages || []].join(", ");
    return r.hit ? (ev.paths || []).join(", ") + tr(" 변경. 함수 diff에 드러나지 않는 동작 변화가 있을 수 있다.", " changed. Behavior outside function diffs may be affected.") : (POLICY.fullRunLabel || tr("전체 실행 대상 파일", "Full-run trigger files")) + tr(" 변경 없음", " unchanged");
  }
  function ruleDetail(r) {
    const ev = r.evidence, { COUPLINGS } = ctx(), F = snap().F;
    if (r.id === "coverage" || r.id === "deps") return fileEvidence(r, ev);
    if (r.id === "coupling") return r.hit ? (ev.groups || []).map((id) => groupOf(id).label + ": " + groupOf(id).note).join(" ") + tr(" 결합된 쪽에 닿는 테스트를 함께 고른다.", " Selecting tests reaching coupled code.") : COUPLINGS.length ? tr("등록된 데이터 결합(", "No changes hitting registered data couplings (") + COUPLINGS.map((g) => g.label).join(", ") + tr(")에 닿는 변경 없음", ")") : tr("등록된 데이터 결합 없음", "No registered data couplings");
    if (r.id === "hub") return r.hit ? (ev.fns || []).map((id) => F[id].name).join(", ") + tr(" 변경. 호출 지점이 많아 ", " changed. High fan-in; widening tests to dependent ") + (ev.crates || []).join(", ") + tr("에 의존하는 " + unit() + " 전체 테스트로 넓힌다.", " " + unit() + "s.") : tr("공통 유틸로 표시된 함수 변경 없음", "No shared utility functions changed");
    return r.hit ? tr("구현체 전부를 영향 범위에 넣었다.", "Included all dispatch implementations in impact.") : cFamily() ? tr("영향 경로에 가상 함수 호출 없음", "No virtual calls on affected paths") : tr("영향 경로에 dyn 호출 없음", "No dyn calls on affected paths");
  }
  function reasonText(r) {
    const F = snap().F;
    if (r.kind === "coverage") return tr("분석 공백으로 확대된 실행 범위", "Widened due to analysis gap");
    if (r.kind === "new") return tr("이 비교에서 추가된 테스트", "Test added in this diff");
    if (r.kind === "dep") return { const: tr("상수 변경", "Const changed"), type: tr("타입 스키마 변경", "Type schema changed"), helper: tr("테스트 헬퍼 변경", "Test helper changed") }[r.depKind] + " · " + r.id;
    if (r.kind === "inputFile") return tr("입력 파일 변경: ", "Input file changed: ") + r.path;
    if (r.kind === "call") return "→ " + F[r.fn].name + (r.d === 1 ? tr(" (직접 호출)", " (direct)") : tr(" (" + r.d + "단계)", " (" + r.d + " hops)"));
    return tr("데이터 결합: ", "Data coupling: ") + groupOf(r.group).label + " (" + F[r.fn].name + ")";
  }
  var esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
  var RX = /(\/\/[^\n]*)|("(?:\\.|[^"\\])*")|(b?'(?:\\.|[^'\\])')|(#\[[^\]]*\])|\b(fn|pub|async|await|let|mut|if|else|match|for|while|loop|in|return|impl|trait|struct|enum|use|mod|self|Self|Some|None|Ok|Err|move|ref|where|as|const|static|crate|super|continue|break|dyn|true|false)\b|\b([A-Z][A-Za-z0-9_]*)\b|\b([a-z_][a-z0-9_]*)!|\b(\d[\d_]*)\b|('[a-z_]+)/g;
  var CLS = [null, "t-com", "t-str", "t-str", "t-attr", "t-kw", "t-type", "t-mac", "t-num", "t-lt"];
  var RX_C = /(\/\/.*|\/\*.*?(?:\*\/|$)|^\s*\*(?:[\s/].*)?$)|((?:u8|[uUL])?"(?:\\.|[^"\\])*")|((?:u8|[uUL])?'(?:\\.|[^'\\])+')|(^\s*#.*)|\b(alignas|alignof|asm|auto|bool|break|case|catch|char|char8_t|char16_t|char32_t|class|co_await|co_return|co_yield|concept|const|consteval|constexpr|constinit|const_cast|continue|decltype|default|delete|do|double|dynamic_cast|else|enum|explicit|export|extern|false|final|float|for|friend|goto|if|inline|int|long|mutable|namespace|new|noexcept|nullptr|operator|override|private|protected|public|register|reinterpret_cast|requires|restrict|return|short|signed|sizeof|static|static_assert|static_cast|struct|switch|template|this|thread_local|throw|true|try|typedef|typeid|typename|union|unsigned|using|virtual|void|volatile|wchar_t|while)\b|\b([A-Z][A-Z0-9_]+)\b|\b([A-Z][A-Za-z0-9_]*)\b|\b(0[xX][0-9a-fA-F']+|\d[\d']*(?:\.\d+)?(?:[eE][+-]?\d+)?)[uUlLfF]*\b/g;
  var CLS_C = [null, "t-com", "t-str", "t-str", "t-attr", "t-kw", "t-mac", "t-type", "t-num"];
  function hl(line) {
    const c = cFamily(), rx = c ? RX_C : RX, cls = c ? CLS_C : CLS;
    let out = "", last = 0, m;
    rx.lastIndex = 0;
    while (m = rx.exec(line)) {
      out += esc(line.slice(last, m.index));
      const gi = m.findIndex((g, i) => i > 0 && g !== void 0);
      out += '<span class="' + cls[gi] + '">' + esc(m[0]) + "</span>";
      last = m.index + m[0].length;
    }
    return out + esc(line.slice(last));
  }
  function topLevel(s) {
    let angle = 0, paren = 0;
    const out = [];
    for (let i = 0; i < s.length; i++) {
      const c = s[i];
      if ((c === "<" || c === "(") && angle === 0 && paren === 0) out.push([i, c]);
      if (c === "<") angle++;
      else if (c === ">") angle = Math.max(0, angle - 1);
      else if (c === "(") paren++;
      else if (c === ")") paren = Math.max(0, paren - 1);
    }
    return out;
  }
  function collapse(s, open, close, first) {
    let out = "", last = 0;
    for (const [at, c] of topLevel(s)) {
      if (c !== open || at < last) continue;
      let depth = 0, end = s.length;
      for (let i = at; i < s.length; i++) {
        if (s[i] === open) depth++;
        else if (s[i] === close && --depth === 0) {
          end = i + 1;
          break;
        }
      }
      out += s.slice(last, at + 1) + (end > at + 2 ? "…" : "") + s.slice(end - 1, end);
      last = end;
      if (first) break;
    }
    return out + s.slice(last);
  }
  function shortName(name, fits) {
    if (fits(name)) return name;
    let s = collapse(name, "(", ")", true);
    if (fits(s)) return s;
    s = collapse(s, "<", ">", false);
    if (fits(s)) return s;
    let rest = s;
    for (let i = rest.indexOf("::"); i >= 0 && i + 2 < rest.length; i = rest.indexOf("::")) {
      rest = rest.slice(i + 2);
      if (fits("…::" + rest)) return "…::" + rest;
    }
    const chars = [...s];
    for (let n = chars.length - 1; n > 0; n--) {
      const t = chars.slice(0, n).join("") + "…";
      if (fits(t)) return t;
    }
    return "…";
  }
  var nameHTML = (name) => cFamily() ? esc(name).replace(/(::|,|\(|&lt;)/g, "$1<wbr>") : esc(name);
  function fileBadge(path) {
    if (!cFamily()) return "";
    const ext = path.slice(path.lastIndexOf(".") + 1), lang2 = ctx().DATA.repo.lang;
    if (ext === "c") return "C";
    if (["cc", "cpp", "cxx", "c++", "C"].includes(ext)) return "C++";
    if (ext === "h") return lang2 === "c" ? tr("C 헤더", "C Header") : tr("헤더", "Header");
    if (["hpp", "hh", "hxx", "h++", "H", "ipp", "tpp"].includes(ext)) return tr("C++ 헤더", "C++ Header");
    return "";
  }
  var badgeHTML = (path) => {
    const b = fileBadge(path);
    return b ? '<span class="fbadge">' + b + "</span>" : "";
  };
  var codeLines = (f) => f.code.split("\n").map((l, i) => '<span class="ln" data-n="' + (f.line + i) + '">' + (hl(l) || " ") + "</span>").join("");
  var codeBlockHTML = (f) => '<div class="codecap"><span>' + esc(f.file) + ":" + f.line + badgeHTML(f.file) + "</span><span>" + esc(ctx().CR[f.cr]) + '</span></div><pre class="code">' + codeLines(f) + "</pre>";
  var crateChipHTML = (cr, n) => '<span class="crate"><i style="background:var(--cr' + ctx().CRI[cr] + ')"></i>' + esc(ctx().CR[cr]) + (n ? " · " + n : "") + "</span>";
  var ekTagHTML = (e) => {
    const k = e && ekOf(e);
    return k ? '<span class="ek ' + k[0] + '">' + esc(k[1]) + "</span>" : "";
  };

  // src/app/bits.tsx
  var _tmpl$ = /* @__PURE__ */ template(`<span class=crate><i>`);
  var _tmpl$2 = /* @__PURE__ */ template(`<span>`);
  var _tmpl$3 = /* @__PURE__ */ template(`<span class=cname>`);
  var _tmpl$4 = /* @__PURE__ */ template(`<span class=fbadge>`);
  var _tmpl$5 = /* @__PURE__ */ template(`<div class=codecap><span>:</span><span>`);
  var _tmpl$6 = /* @__PURE__ */ template(`<pre class=code>`);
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
    const k = p.e && ekOf(p.e);
    return k ? (() => {
      var _el$3 = _tmpl$2();
      insert(_el$3, () => k[1]);
      createRenderEffect(() => className(_el$3, "ek " + k[0]));
      return _el$3;
    })() : null;
  }
  function FnName(p) {
    return cFamily() ? (() => {
      var _el$4 = _tmpl$3();
      createRenderEffect(() => _el$4.innerHTML = nameHTML(p.n));
      return _el$4;
    })() : p.n;
  }
  function FileBadge(p) {
    const b = fileBadge(p.path);
    return b ? (() => {
      var _el$5 = _tmpl$4();
      insert(_el$5, b);
      return _el$5;
    })() : null;
  }
  function CodeBlock(p) {
    return [(() => {
      var _el$6 = _tmpl$5(), _el$7 = _el$6.firstChild, _el$8 = _el$7.firstChild, _el$9 = _el$7.nextSibling;
      insert(_el$7, () => p.f.file, _el$8);
      insert(_el$7, () => p.f.line, null);
      insert(_el$7, createComponent(FileBadge, {
        get path() {
          return p.f.file;
        }
      }), null);
      insert(_el$9, () => ctx().CR[p.f.cr]);
      return _el$6;
    })(), (() => {
      var _el$0 = _tmpl$6();
      createRenderEffect(() => _el$0.innerHTML = codeLines(p.f));
      return _el$0;
    })()];
  }

  // src/app/later.ts
  var lastInput = -Infinity;
  for (const ev of ["pointerdown", "click", "keydown"]) addEventListener(ev, () => {
    lastInput = performance.now();
  }, { capture: true, passive: true });
  var QUIET = 1e3;
  function afterPaint(f, background = false) {
    let done = false, t = 0;
    const run = () => {
      if (done) return;
      const wait = background ? lastInput + QUIET - performance.now() : 0;
      if (wait > 0) {
        clearTimeout(t);
        t = setTimeout(run, wait);
        return;
      }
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
  function progressive(total, first, step, background = false) {
    if (total <= first) return () => total;
    const [n, setN] = createSignal(first);
    let stop = afterPaint(function more() {
      const next = Math.min(total, n() + step);
      setN(next);
      if (next < total) stop = afterPaint(more, background);
    }, background);
    onCleanup(() => stop());
    return n;
  }

  // src/app/tree.ts
  var expandDepth = 3;
  var firstSeen = /* @__PURE__ */ new Map();
  var firstInContext = /* @__PURE__ */ new Map();
  var stateKey = (id, ctx2) => JSON.stringify([id, ctx2]);
  var tree = () => document.getElementById("tree");
  var isNode = (x) => !!x && x.classList.contains("node");
  function stepEdge(e, cur2) {
    if (e.ctx === void 0) return [null];
    const out = [];
    if (cur2 === null) {
      let anyWild = false;
      for (const [from, to] of e.ctx) {
        if (from === null) {
          anyWild = true;
          if (!out.includes(to)) out.push(to);
        }
      }
      if (!anyWild) out.push(null);
    } else {
      const hasSpecific = e.ctx.some(([from]) => from !== null);
      for (const [from, to] of e.ctx) {
        if (hasSpecific ? from === cur2 : true) {
          if (!out.includes(to)) out.push(to);
        }
      }
    }
    return out;
  }
  function kidsOf(id, ctx2) {
    const raw = snap().E[id] || [];
    const out = [];
    for (const e of raw) {
      for (const next of stepEdge(e, ctx2)) out.push({ e, ctx: next });
    }
    return out;
  }
  function rowBadges(f, e, cyc, dup) {
    return (e && e.cond ? '<span class="cond">' + esc(e.cond) + "</span>" : "") + (e && e.d ? '<span class="dchip d-' + e.d + '">' + (e.d === "add" ? tr("호출 추가", "Call added") : tr("호출 삭제", "Call removed")) + "</span>" : "") + (f.hub ? '<span class="tag">' + tr("공통 유틸 · ", "Shared util · ") + esc(f.hub) + "</span>" : "") + (cyc ? '<span class="tag">' + tr("순환", "Cycle") + "</span>" : "") + (dup && !cyc ? '<button class="jump">' + tr("위에도 나옴 · 이동", "Shown above · Jump") + "</button>" : "");
  }
  function makeNode(id, depth, e, anc, ctx2) {
    const S = snap(), f = S.F[id], kids = kidsOf(id, ctx2), state = stateKey(id, ctx2);
    const cyc = anc.includes(state), dup = firstInContext.has(state);
    const node = document.createElement("div");
    node.className = "node" + (f.hub ? " hub" : "");
    node.dataset.id = id;
    node._depth = depth;
    node._anc = anc.concat(state);
    node._ctx = ctx2;
    const canOpen = kids.length > 0 && !cyc;
    node.innerHTML = '<div class="row' + (e && e.d === "del" ? " edel" : "") + '"><button type="button" class="caret' + (canOpen ? "" : " none") + '" aria-expanded="false" aria-label="' + tr("하위 호출 펼치기", "Toggle callees") + '"' + (canOpen ? "" : ' tabindex="-1"') + '><svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M3 1.5L7 5L3 8.5" fill="none" stroke="currentColor" stroke-width="1.4"/></svg></button><span class="step" title="' + tr("커맨드에서 이 갈래로 몇 번째 호출인지", "Call depth along this branch from command handler") + '">' + depth + "</span>" + ekTagHTML(e) + '<button class="fname">' + nameHTML(f.name) + "</button>" + (f.d ? '<span class="dchip d-' + f.d + '">' + dlabel(f.d) + "</span>" : "") + crateChipHTML(f.cr) + rowBadges(f, e, cyc, dup) + '<span class="rowsp"></span><button class="codebtn" aria-pressed="false">' + tr("코드", "Code") + '</button></div><div class="sum">' + esc(f.sum) + '</div><div class="codewrap" hidden></div><div class="kids" hidden></div>';
    if (!dup) firstInContext.set(state, node);
    if (!firstSeen.has(id)) firstSeen.set(id, node);
    node._auto = canOpen && !dup && depth < expandDepth;
    return node;
  }
  function expand(node, open) {
    const kidsEl = node.querySelector(":scope > .kids"), caret = node.querySelector(":scope > .row .caret");
    if (caret.classList.contains("none")) return;
    if (open && !node._rendered) {
      node._rendered = true;
      for (const { e, ctx: ctx2 } of kidsOf(node.dataset.id, node._ctx)) {
        const child = makeNode(e.to, node._depth + 1, e, node._anc, ctx2);
        kidsEl.appendChild(child);
        if (child._auto) expand(child, true);
      }
    }
    kidsEl.hidden = !open;
    caret.setAttribute("aria-expanded", String(open));
  }
  function renderTree() {
    firstSeen.clear();
    firstInContext.clear();
    const t = tree();
    t.innerHTML = "";
    const cmd = snap().CMD[cur()];
    if (!cmd) {
      t.textContent = tr("외부 커맨드가 없습니다. 검색이나 그래프 지도로 함수를 찾아보세요.", "No external commands. Find functions using search or the repository graph.");
      return;
    }
    const root = makeNode(cmd.root, 1, null, [], null);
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
    const root = tree().querySelector(":scope > .node");
    if (!isNode(root) || root.dataset.id !== path[0]) return;
    let candidates = [root];
    for (let i = 1; i < path.length; i++) {
      const next = /* @__PURE__ */ new Map();
      for (const parent of candidates) {
        expand(parent, true);
        for (const child of parent.querySelector(":scope > .kids").children) {
          if (isNode(child) && child.dataset.id === path[i]) next.set(child._ctx, child);
        }
      }
      if (!next.size) return;
      candidates = [...next.values()];
    }
    const node = candidates[0];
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
        const first = firstInContext.get(stateKey(id, node._ctx));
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

  // src/app/mapcanvas.ts
  var TEXT = 0;
  var VERB = 1;
  var DIST = 2;
  var SVGNS = "http://www.w3.org/2000/svg";
  var none = (v) => !v || v === "none" || v === "transparent" || v === "rgba(0, 0, 0, 0)";
  function inkOf(el) {
    const s = getComputedStyle(el), dash = s.strokeDasharray;
    return {
      fill: s.fill,
      stroke: s.stroke,
      sw: parseFloat(s.strokeWidth) || 0,
      dash: !dash || dash === "none" ? [] : dash.split(/[ ,]+/).map(parseFloat).filter((v) => v >= 0),
      fo: +s.fillOpacity,
      so: +s.strokeOpacity,
      op: +s.opacity,
      font: s.fontStyle + " " + s.fontWeight + " " + s.fontSize + " " + s.fontFamily,
      size: parseFloat(s.fontSize) || 12,
      strike: (s.textDecorationLine || s.textDecoration || "").indexOf("line-through") >= 0,
      ls: s.letterSpacing,
      show: s.display !== "none"
    };
  }
  var ctx2d = (cv) => cv.getContext("2d", { willReadFrequently: true });
  function joined(list, look, path) {
    const out = /* @__PURE__ */ new Map();
    for (const i of list) {
      const k = look(i);
      let p = out.get(k);
      if (!p) out.set(k, p = new Path2D());
      p.addPath(path(i));
    }
    return out;
  }
  function rrect(c, x, y, w, h, r) {
    if (c.roundRect) {
      c.roundRect(x, y, w, h, r);
      return;
    }
    r = Math.min(r, w / 2, h / 2);
    c.moveTo(x + r, y);
    c.arcTo(x + w, y, x + w, y + h, r);
    c.arcTo(x + w, y + h, x, y + h, r);
    c.arcTo(x, y + h, x, y, r);
    c.arcTo(x, y, x + w, y, r);
    c.closePath();
  }
  var MapCanvas = class {
    constructor(cv, host) {
      this.cv = cv;
      this.c = ctx2d(cv);
      this.le = document.createElement("canvas");
      this.ln = document.createElement("canvas");
      const p = this.probe = document.createElementNS(SVGNS, "svg");
      p.id = "gprobe";
      p.setAttribute("aria-hidden", "true");
      p.innerHTML = '<g class="gn"><rect class="box"/><text>x</text><text class="vb">x</text><text class="dn">x</text><g class="dm"><rect/><text>x</text></g></g><path class="ah"/><path class="ge"/><g class="gcl"><rect class="area"/><text>x</text></g><g class="gn"><g class="badge"><rect/><text>x</text></g></g>';
      host.appendChild(p);
      const gs = p.querySelectorAll(":scope > g");
      this.pn = gs[0];
      this.pc = gs[1];
      this.pb = gs[2];
      this.pe = p.querySelector(".ge");
      this.ph = p.querySelector(".ah");
    }
    cv;
    c;
    probe;
    pn;
    pe;
    ph;
    pc;
    pb;
    inks = /* @__PURE__ */ new Map();
    /** marks and badges of faded nodes, drawn whole and then faded (as the SVG fades a node), at the scale `spriteAt` */
    sprites = /* @__PURE__ */ new Map();
    spriteAt = 0;
    map = null;
    w = 0;
    h = 0;
    dpr = 1;
    /** the two layers and what they were drawn for */
    le;
    ln;
    lkey = "";
    /** Colours follow the theme: forget them when it changes. */
    restyle() {
      this.inks.clear();
      this.sprites.clear();
      this.lkey = "";
    }
    setMap(m) {
      this.map = m;
      this.lkey = "";
    }
    resize(w, h) {
      const dpr = window.devicePixelRatio || 1;
      if (w === this.w && h === this.h && dpr === this.dpr) return false;
      this.w = w;
      this.h = h;
      this.dpr = dpr;
      this.lkey = "";
      const W = Math.max(1, Math.round(w * dpr)), H = Math.max(1, Math.round(h * dpr));
      for (const cv of [this.cv, this.le, this.ln]) {
        cv.width = W;
        cv.height = H;
      }
      this.cv.style.width = w + "px";
      this.cv.style.height = h + "px";
      return true;
    }
    ink(key, read) {
      let v = this.inks.get(key);
      if (v === void 0) {
        v = read();
        this.inks.set(key, v);
      }
      return v;
    }
    nodeInk(cls, dm) {
      return this.ink("n" + cls + "|" + dm, () => {
        const g = this.pn;
        g.setAttribute("class", cls);
        const t = g.children, dmg = t[4];
        dmg.setAttribute("class", "dm" + (dm ? " d-" + dm : ""));
        return { g: inkOf(g), box: inkOf(t[0]), text: inkOf(t[1]), vb: inkOf(t[2]), dn: inkOf(t[3]), dm: inkOf(dmg.children[0]), dmText: inkOf(dmg.children[1]) };
      });
    }
    badgeInk(cls, ind) {
      return this.ink("b" + cls + "|" + ind, () => {
        this.pb.setAttribute("class", cls);
        const b = this.pb.children[0];
        b.setAttribute("class", "badge" + (ind ? " ind" : ""));
        return { rect: inkOf(b.children[0]), text: inkOf(b.children[1]) };
      });
    }
    edgeInk(cls) {
      return this.ink("e" + cls, () => {
        this.pe.setAttribute("class", cls);
        return inkOf(this.pe);
      });
    }
    headInk(cls) {
      return this.ink("h" + cls, () => {
        this.ph.setAttribute("class", cls);
        return inkOf(this.ph);
      });
    }
    clusterInk(cls) {
      return this.ink("c" + cls, () => {
        this.pc.setAttribute("class", cls);
        return { area: inkOf(this.pc.children[0]), text: inkOf(this.pc.children[1]) };
      });
    }
    color(v) {
      return v ? this.ink("v" + v, () => getComputedStyle(this.probe).getPropertyValue(v).trim()) : "";
    }
    /** Draws the map at the view `vp` (the SVG's translate and scale). */
    draw(vp2, L, sig) {
      const m = this.map;
      if (!m || !this.w || !this.h) return;
      const key = [vp2.x, vp2.y, vp2.k, this.w, this.h, this.dpr, L.dim, sig].join(" ");
      if (key !== this.lkey) {
        this.layers(m, vp2, L);
        this.lkey = key;
      }
      const c = this.c, d = this.dpr;
      if (this.spriteAt !== d * vp2.k) {
        this.sprites.clear();
        this.spriteAt = d * vp2.k;
      }
      c.setTransform(1, 0, 0, 1, 0, 0);
      c.globalAlpha = 1;
      c.clearRect(0, 0, this.cv.width, this.cv.height);
      c.drawImage(this.le, 0, 0);
      c.setTransform(d * vp2.k, 0, 0, d * vp2.k, d * vp2.x, d * vp2.y);
      const offE = [], offN = [];
      for (let i = 0; i < m.edges.length; i++) if (L.edgeOff(i)) offE.push(i);
      for (let i = 0; i < m.nodes.length; i++) if (L.nodeOff(i)) offN.push(i);
      const rank = (i) => {
        const k = L.edge(i, false);
        return k.indexOf(" up") >= 0 ? 2 : k.indexOf(" down") >= 0 ? 1 : 0;
      };
      offE.sort((a, b) => rank(a) - rank(b) || a - b);
      this.edges(m, offE, (i) => L.edge(i, false));
      this.heads(offE, (i) => L.head(i, false));
      c.setTransform(1, 0, 0, 1, 0, 0);
      c.globalAlpha = 1;
      c.drawImage(this.ln, 0, 0);
      c.setTransform(d * vp2.k, 0, 0, d * vp2.k, d * vp2.x, d * vp2.y);
      this.nodes(m, offN, (i) => L.node(i, false));
      this.badges(m, L);
      c.globalAlpha = 1;
    }
    layers(m, vp2, L) {
      const keep = this.c, d = this.dpr, all = (n) => Array.from({ length: n }, (_, i) => i);
      if (this.spriteAt !== d * vp2.k) {
        this.sprites.clear();
        this.spriteAt = d * vp2.k;
      }
      for (const [cv, f] of [
        [this.le, () => {
          this.clusters(m);
          this.edges(m, all(m.edges.length), (i) => L.edge(i, true));
          this.heads(all(m.edges.length), (i) => L.head(i, true));
        }],
        [this.ln, () => this.nodes(m, all(m.nodes.length), (i) => L.node(i, true))]
      ]) {
        const c = ctx2d(cv);
        c.setTransform(1, 0, 0, 1, 0, 0);
        c.globalAlpha = 1;
        c.clearRect(0, 0, cv.width, cv.height);
        c.setTransform(d * vp2.k, 0, 0, d * vp2.k, d * vp2.x, d * vp2.y);
        this.c = c;
        f();
      }
      this.c = keep;
    }
    clusters(m) {
      const c = this.c;
      for (const cl of m.clusters) {
        const k = this.clusterInk(cl.cls), a = k.area;
        for (const [x, y, w, h] of cl.rects) {
          c.beginPath();
          rrect(c, x, y, w, h, 0);
          if (!none(a.fill)) {
            c.globalAlpha = a.fo * a.op;
            c.fillStyle = a.fill;
            c.fill();
          }
          if (!none(a.stroke) && a.sw) {
            c.globalAlpha = a.so * a.op;
            c.strokeStyle = a.stroke;
            c.lineWidth = a.sw;
            c.setLineDash(a.dash);
            c.stroke();
          }
        }
        const t = k.text, bar = this.color(cl.bar);
        for (const [x, y] of cl.titles) {
          if (bar) {
            c.globalAlpha = 1;
            c.fillStyle = bar;
            c.beginPath();
            rrect(c, x + 12, y + 13, 6, 6, 0);
            c.fill();
          }
          c.globalAlpha = t.fo * t.op;
          c.fillStyle = t.fill;
          c.font = t.font;
          this.spacing(t.ls);
          c.fillText(cl.title, x + (cl.bar ? 24 : 12), y + 20);
        }
        this.spacing("0px");
      }
    }
    spacing(ls) {
      const c = this.c;
      if ("letterSpacing" in c) c.letterSpacing = !ls || ls === "normal" ? "0px" : ls;
    }
    edges(m, list, cls) {
      const c = this.c;
      for (const [k, p] of joined(list, cls, (i) => m.edges[i])) {
        const e = this.edgeInk(k);
        if (none(e.stroke) || !e.sw) continue;
        c.strokeStyle = e.stroke;
        c.lineWidth = e.sw;
        c.setLineDash(e.dash);
        c.globalAlpha = e.so * e.op;
        c.stroke(p);
      }
      c.setLineDash([]);
    }
    heads(list, head) {
      const c = this.c, hs = list.map(head);
      for (const [k, p] of joined(hs.map((_, j) => j), (j) => hs[j][1], (j) => hs[j][0])) {
        const e = this.headInk(k);
        if (none(e.fill)) continue;
        c.fillStyle = e.fill;
        c.globalAlpha = e.fo * e.op;
        c.fill(p);
      }
    }
    /** Nodes do not overlap, so each part is drawn for all nodes of a look at once. */
    nodes(m, list, cls) {
      const inks = list.map((i) => this.nodeInk(cls(i), m.nodes[i].dm));
      const looks = /* @__PURE__ */ new Map();
      list.forEach((i, j) => {
        const k = inks[j], g = looks.get(k);
        if (g) g.push(i);
        else looks.set(k, [i]);
      });
      this.nodeBoxes(m, looks);
      this.nodeLabels(m, list, inks);
      this.nodeMarks(m, looks);
    }
    nodeBoxes(m, looks) {
      const c = this.c;
      for (const [k, ids] of looks) {
        const b = k.box, op = k.g.op;
        c.beginPath();
        for (const i of ids) {
          const n = m.nodes[i];
          rrect(c, n.x, n.y, n.w, n.h, n.rx);
        }
        if (!none(b.fill)) {
          c.globalAlpha = op * b.fo;
          c.fillStyle = b.fill;
          c.fill();
        }
        if (!none(b.stroke) && b.sw) {
          c.globalAlpha = op * b.so;
          c.strokeStyle = b.stroke;
          c.lineWidth = b.sw;
          c.setLineDash(b.dash);
          c.stroke();
          c.setLineDash([]);
        }
        const bars = /* @__PURE__ */ new Map();
        for (const i of ids) {
          const bar = m.nodes[i].bar;
          if (bar) {
            const g = bars.get(bar);
            if (g) g.push(i);
            else bars.set(bar, [i]);
          }
        }
        c.globalAlpha = op;
        for (const [bar, bi] of bars) {
          c.fillStyle = this.color(bar);
          c.beginPath();
          for (const i of bi) {
            const n = m.nodes[i];
            rrect(c, n.x + 5, n.y + 7, 2, n.h - 14, 0);
          }
          c.fill();
        }
      }
    }
    nodeLabels(m, list, inks) {
      const c = this.c;
      const groups = /* @__PURE__ */ new Map();
      list.forEach((i, j) => {
        const n = m.nodes[i], k = inks[j];
        for (const [s, x, y, kind] of n.texts) {
          const t = kind === VERB ? k.vb : kind === DIST ? k.dn : k.text, op = k.g.op * t.fo * t.op, key = t.font + "|" + t.fill + "|" + op;
          const g = groups.get(key), row = [t, op, n, s, x, y];
          if (g) g.push(row);
          else groups.set(key, [row]);
        }
      });
      for (const rows of groups.values()) {
        const [t, op] = rows[0];
        c.globalAlpha = op;
        c.fillStyle = t.fill;
        c.font = t.font;
        for (const [, , n, s, x, y] of rows) {
          c.fillText(s, n.x + x, n.y + y);
          if (t.strike) {
            const w = c.measureText(s).width;
            c.fillRect(n.x + x, n.y + y - t.size * 0.3, w, Math.max(1, t.size / 14));
          }
        }
      }
    }
    nodeMarks(m, looks) {
      const c = this.c;
      c.textAlign = "center";
      for (const [k, ids] of looks) {
        const marked2 = ids.filter((i) => m.nodes[i].dm);
        if (!marked2.length) continue;
        const op = k.g.op;
        if (op < 1) {
          c.globalAlpha = op;
          for (const i of marked2) {
            const n = m.nodes[i];
            c.drawImage(this.sprite("m" + n.dm + n.dmLabel + k.dm.fill, 30, 15, (s) => this.mark(s, k, n.dmLabel)), n.x + n.w - 22, n.y - 8, 30, 15);
          }
          continue;
        }
        c.globalAlpha = op * k.dm.fo;
        c.fillStyle = k.dm.fill;
        c.beginPath();
        for (const i of marked2) {
          const n = m.nodes[i];
          rrect(c, n.x + n.w - 22, n.y - 8, 30, 15, 0);
        }
        c.fill();
        c.globalAlpha = op * k.dmText.fo;
        c.fillStyle = k.dmText.fill;
        c.font = k.dmText.font;
        for (const i of marked2) {
          const n = m.nodes[i];
          c.fillText(n.dmLabel, n.x + n.w - 7, n.y + 3);
        }
      }
      c.textAlign = "start";
    }
    /** A small picture of w x h map units, drawn at the scale of the map on screen. */
    sprite(key, w, h, draw) {
      let cv = this.sprites.get(key);
      if (!cv) {
        const s = this.spriteAt || 1;
        cv = document.createElement("canvas");
        cv.width = Math.max(1, Math.ceil(w * s));
        cv.height = Math.max(1, Math.ceil(h * s));
        const c = ctx2d(cv);
        c.scale(cv.width / w, cv.height / h);
        draw(c);
        this.sprites.set(key, cv);
      }
      return cv;
    }
    mark(c, k, label) {
      c.globalAlpha = k.dm.fo;
      c.fillStyle = k.dm.fill;
      c.beginPath();
      rrect(c, 0, 0, 30, 15, 0);
      c.fill();
      c.globalAlpha = k.dmText.fo;
      c.fillStyle = k.dmText.fill;
      c.font = k.dmText.font;
      c.textAlign = "center";
      c.fillText(label, 15, 11);
    }
    badges(m, L) {
      const c = this.c;
      c.textAlign = "center";
      m.nodes.forEach((n, i) => {
        const b = L.badge(i);
        if (!b) return;
        const cls = L.node(i, false), op = this.nodeInk(cls, n.dm).g.op, k = this.badgeInk(cls, b.ind);
        if (op < 1) {
          c.globalAlpha = op;
          c.drawImage(this.sprite("b" + b.label + b.w + k.rect.fill + k.text.fill, b.w, 18, (s) => {
            s.globalAlpha = k.rect.fo;
            s.fillStyle = k.rect.fill;
            s.beginPath();
            rrect(s, 0, 0, b.w, 18, 0);
            s.fill();
            s.globalAlpha = k.text.fo;
            s.fillStyle = k.text.fill;
            s.font = k.text.font;
            s.textAlign = "center";
            s.fillText(b.label, b.w / 2, 13);
          }), n.x + b.x, n.y - 12, b.w, 18);
          return;
        }
        c.globalAlpha = op * k.rect.fo;
        c.fillStyle = k.rect.fill;
        c.beginPath();
        rrect(c, n.x + b.x, n.y - 12, b.w, 18, 0);
        c.fill();
        c.globalAlpha = op * k.text.fo;
        c.fillStyle = k.text.fill;
        c.font = k.text.font;
        c.fillText(b.label, n.x + b.x + b.w / 2, n.y + 1);
      });
      c.textAlign = "start";
    }
  };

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
    TW.clear();
  }
  function expandMap() {
    const key = gScope() === "all" ? "all" : cur();
    LIMITS[key] = (LIMITS[key] || LIMIT) + LIMIT;
    delete LAYOUTS[key];
    renderGraph(true);
  }
  var clearCachedLayouts = () => {
    for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k];
    TW.clear();
  };
  var $ = (s) => document.querySelector(s);
  var MONO = '500 12px "JetBrains Mono", ui-monospace, monospace';
  var MONO_S = '500 10.5px "JetBrains Mono", ui-monospace, monospace';
  var mctx = document.createElement("canvas").getContext("2d");
  var TW = /* @__PURE__ */ new Map();
  function tw(s, font) {
    const f = font || MONO, key = f + "\n" + s, got = TW.get(key);
    if (got !== void 0) return got;
    if (!mctx) return s.length * 7.3;
    if (mctx.font !== f) mctx.font = f;
    const w = mctx.measureText(s).width || s.length * 7.3;
    TW.set(key, w);
    return w;
  }
  var NAME_MAX = 360;
  var fnLabel = (name) => cFamily() ? shortName(name, (s) => tw(s) <= NAME_MAX) : name;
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
        case "fn": {
          const label = fnLabel(F[n.ref].name);
          return { ...base, id: n.ref, label, w: tw(label) + (showD ? 50 : 30), h: 30 };
        }
        case "more": {
          const label = "+" + n.count.toLocaleString() + tr("개 더", " more");
          return { ...base, id: "more:" + n.ref, label, w: tw(label) + 30, h: 30 };
        }
        case "crate": {
          const label = (CR[n.ref] || n.ref) + " · " + (isEn() ? n.count.toLocaleString() + " fns" : "함수 " + n.count.toLocaleString() + "개");
          return { ...base, id: "cr:" + n.ref, label, w: tw(label) + 30, h: 30 };
        }
        default: {
          const label = n.ref + " · " + (isEn() ? n.count.toLocaleString() + " cmds" : "커맨드 " + n.count.toLocaleString() + "개");
          return { ...base, id: "grp:" + n.ref, label, w: tw(label) + 30, h: 34 };
        }
      }
    });
    const marked2 = nodes.filter((n) => n.kind === "fn" && F[n.ref].lt);
    if (marked2.length) ENG.reachedOf(S, marked2.map((n) => n.ref)).forEach((r, i) => {
      if (r === "library") marked2[i].lib = true;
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
      const title = r.kind === "cmd" ? tr("외부 커맨드", "External Commands") : r.kind === "crates" ? isEn() ? unit() + "s (folded by " + unit() + ")" : unit() + " (함수가 많아 " + unit() + " 단위로 접음)" : CR[r.cr];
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
    return '<g class="dm d-' + d + '" transform="translate(' + fx(w - pw + 8) + ',-8)"><rect width="' + pw + '" height="15" rx="0"/><text x="' + pw / 2 + '" y="11" text-anchor="middle">' + dlabel(d) + "</text></g>";
  }
  var FADE_LIMIT = 150;
  var CANVAS_NODES = 250;
  var CANVAS_EDGES = 800;
  var E_NONE = 0;
  var E_UP = 1;
  var E_DOWN = 2;
  var E_DIM = 3;
  function strokeW(h, st) {
    return h.dd === "add" ? 2.2 : h.dd === "del" ? 1.6 : st === E_UP ? 2.4 : st === E_DOWN ? 1.8 : h.k === "chan" || h.k === "spawn" || h.k === "net" ? 1.6 : 1.3;
  }
  var f2 = (v) => v.toFixed(2);
  function headD(h, sw) {
    const bx = h.x - 6.3 * sw * h.ux, by = h.y - 6.3 * sw * h.uy, nx = -2.8 * sw * h.uy, ny = 2.8 * sw * h.ux;
    return "M" + f2(bx + nx) + "," + f2(by + ny) + "L" + f2(h.x) + "," + f2(h.y) + "L" + f2(bx - nx) + "," + f2(by - ny) + "Z";
  }
  function headOf(p, k, dd) {
    const r = (v) => +fx(v), x = r(p[p.length - 1].x), y = r(p[p.length - 1].y);
    let dx = 0, dy = 0;
    for (let i = p.length - 2; i >= 0 && !dx && !dy; i--) {
      dx = x - r(p[i].x);
      dy = y - r(p[i].y);
    }
    const l = Math.hypot(dx, dy), cls = "ge k-" + k + (dd ? " d-" + dd : "");
    return l ? { x, y, ux: dx / l, uy: dy / l, k, dd, cls, sz: {} } : { x, y, ux: 1, uy: 0, k, dd, cls, sz: {} };
  }
  var arrow = (h, sw) => h.sz[sw] || (h.sz[sw] = headD(h, sw));
  var arrowPath = (h, sw) => {
    const pp = h.pp || (h.pp = {});
    return pp[sw] || (pp[sw] = new Path2D(arrow(h, sw)));
  };
  function arrowLayers(hd) {
    const half = 3.15 * 2.4, cell = 2 * Math.hypot(half, 2.8 * 2.4), grid = /* @__PURE__ */ new Map(), out = [];
    const cx = hd.map((h) => h.x - h.ux * half), cy = hd.map((h) => h.y - h.uy * half);
    hd.forEach((_, i) => {
      const gx = Math.floor(cx[i] / cell), gy = Math.floor(cy[i] / cell), used = /* @__PURE__ */ new Set();
      for (let a = -1; a <= 1; a++) for (let b = -1; b <= 1; b++) for (const j of grid.get(gx + a + "," + (gy + b)) || []) if (Math.hypot(cx[i] - cx[j], cy[i] - cy[j]) < cell) used.add(out[j]);
      let l = 0;
      while (used.has(l)) l++;
      out.push(l);
      const key = gx + "," + gy, cellList = grid.get(key);
      if (cellList) cellList.push(i);
      else grid.set(key, [i]);
    });
    return out;
  }
  var E_CLASS = ["", " up", " down", " dim"];
  var headColor = (h, st) => st === E_UP ? "up" : st === E_DOWN ? "down" : h.dd ? "d" + h.dd : h.k;
  var E_ORDER = [1, 3, 2, 0];
  var DR = null;
  var N_SEL = 1;
  var N_UP = 2;
  var N_DOWN = 4;
  var N_DIM = 8;
  var N_CUR = 16;
  var NFLAGS = [[N_SEL, "sel"], [N_UP, "up"], [N_DOWN, "down"], [N_DIM, "dim"], [N_CUR, "cur"]];
  function cvNode(n, x, y, ty, CRI, sp) {
    const S = snap(), base = { x, y, w: +fx(n.w), h: n.h, rx: 2, bar: null, texts: [], dm: null, dmLabel: "" };
    const mark = (d) => {
      if (diff() && d) {
        base.dm = d;
        base.dmLabel = dlabel(d);
      }
    };
    if (n.kind === "cmd" && n.c) {
      const c = n.c;
      base.rx = 2;
      base.texts.push([c.verb, 14, ty, VERB], [c.label, +fx(24 + tw(c.verb, MONO_S)), ty, TEXT]);
      mark(c.d);
    } else if (n.kind !== "fn") {
      if (n.kind === "crate") base.bar = "--cr" + CRI[n.ref];
      base.texts.push([n.label, 16, ty, TEXT]);
    } else {
      const f = S.F[n.id], st = sp && sp.get(n.id);
      base.bar = "--cr" + CRI[f.cr];
      if (sp) base.texts.push([st ? String(st.d) : "–", 16, ty, DIST]);
      base.texts.push([n.label, sp ? 36 : 16, ty, TEXT]);
      mark(f.d);
    }
    return base;
  }
  var PAINTER = null;
  var painter = () => PAINTER || (PAINTER = new MapCanvas($("#gcv"), $(".gwrap")));
  function sizeCanvas() {
    const w = $(".gwrap");
    return painter().resize(w.clientWidth, w.clientHeight);
  }
  var FLAG_CLASSES = /* @__PURE__ */ new Set(["sel", "up", "down", "dim"]);
  var baseClass = (g) => (g.getAttribute("class") || "").split(" ").filter((t) => !FLAG_CLASSES.has(t)).join(" ");
  function nodeClass(base, fl) {
    let s = base;
    for (const [bit, c] of NFLAGS) if (bit !== N_CUR && fl & bit) s += " " + c;
    return s;
  }
  var MO = null;
  function syncBase(recs) {
    const R = DR;
    if (!R || !R.cv) return false;
    let changed = false;
    for (const r of recs) {
      const g = r.target;
      if (!g.classList.contains("gn")) continue;
      const i = R.nodes.indexOf(g);
      if (i < 0) continue;
      const b = baseClass(g);
      if (b !== R.base[i]) {
        R.base[i] = b;
        changed = true;
      }
    }
    return changed;
  }
  function paint() {
    paintAsked = false;
    const R = DR;
    if (!R || !R.cv || view() !== "graph") return;
    if (MO) syncBase(MO.takeRecords());
    const dim = R.on, eBase = dim ? E_DIM : E_NONE, nOff = dim ? N_DIM : 0;
    const looks = {
      dim,
      node: (i, b) => nodeClass(R.base[i], b ? nOff : R.ns[i]),
      edge: (i, b) => R.hd[i].cls + E_CLASS[b ? eBase : R.es[i]],
      head: (i, b) => {
        const h = R.hd[i], st = b ? eBase : R.es[i];
        return [arrowPath(h, strokeW(h, st)), "ah mk-" + headColor(h, st) + (st === E_DIM ? " dim" : "")];
      },
      nodeOff: (i) => (R.ns[i] & (N_SEL | N_UP | N_DOWN | N_DIM)) !== nOff,
      edgeOff: (i) => R.es[i] !== eBase,
      badge: (i) => R.bl[i]
    };
    painter().draw({ x: +fx(vp.x), y: +fx(vp.y), k: +vp.k.toFixed(4) }, looks, R.base.join("|"));
  }
  var paintAsked = false;
  function askPaint() {
    if (!DR || !DR.cv || paintAsked) return;
    paintAsked = true;
    requestAnimationFrame(() => {
      if (paintAsked) paint();
    });
  }
  function renderClusters(L, cvm) {
    const { CRI } = ctx();
    let s = "";
    if (cvm) for (const c of L.clusters) cvm.clusters.push({ cls: "gcl" + (c.id === "cl:cmd" ? " gcl-cmd" : ""), rects: c.rects, titles: c.titles, title: c.title, bar: c.cr ? "--cr" + CRI[c.cr] : null });
    else for (const c of L.clusters) {
      s += '<g class="gcl' + (c.id === "cl:cmd" ? " gcl-cmd" : "") + '">' + c.rects.map(([rx, ry, rw, rh]) => '<rect class="area" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '" rx="0"/>').join("") + c.titles.map(([x, y]) => (c.cr ? '<rect x="' + fx(x + 12) + '" y="' + fx(y + 13) + '" width="6" height="6" rx="0" style="fill:var(--cr' + CRI[c.cr] + ')"/>' : "") + '<text x="' + fx(x + (c.cr ? 24 : 12)) + '" y="' + fx(y + 20) + '">' + esc(c.title) + "</text>").join("") + "</g>";
    }
    return s;
  }
  function renderEdges(L, cvm, hd, many) {
    let s = "";
    for (const e of L.edges) {
      const h = headOf(e.pts, e.k, e.dd);
      hd.push(h);
      if (cvm) {
        cvm.edges.push(new Path2D(pathD(e.pts)));
        continue;
      }
      s += '<path class="' + h.cls + '" d="' + pathD(e.pts) + '"/>' + (many ? "" : '<path class="ah mk-' + headColor(h, E_NONE) + '" d="' + arrow(h, strokeW(h, E_NONE)) + '"/>');
    }
    if (many && !cvm) s += '<g class="ahs"></g>';
    return s;
  }
  function groupNode(n, x, y, ty, CRI) {
    const cls = n.kind === "more" ? " moren" : n.kind === "crate" ? " craten" : " grpn", tip = n.kind === "more" ? isEn() ? n.count.toLocaleString() + " more functions in this " + unit() + ". Click to expand +400" : "이 " + unit() + "에서 지도에 다 그리지 않은 함수 " + n.count.toLocaleString() + "개. 누르면 400개 더 그립니다" : n.label;
    return '<g class="gn' + cls + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + "," + fx(y) + ')"><title>' + esc(tip) + '</title><rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="2"/>' + (n.kind === "crate" ? '<rect x="5" y="7" width="2" height="' + (n.h - 14) + '" rx="0" style="fill:var(--cr' + CRI[n.ref] + ')"/>' : "") + '<text x="16" y="' + ty + '">' + esc(n.label) + "</text></g>";
  }
  function renderNodes(L, cvm, sp) {
    const S = snap(), F = S.F, CRI = ctx().CRI;
    let s = "";
    for (const n of L.nodes) {
      const x = n.x - n.w / 2, y = n.y - n.h / 2, ty = n.h / 2 + 4;
      if (cvm) cvm.nodes.push(cvNode(n, x, y, ty, CRI, sp));
      if (n.kind === "cmd" && n.c) {
        const c = n.c;
        s += '<g class="gn cmdn' + (c.d ? " d-" + c.d : "") + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + "," + fx(y) + ')"><title>' + esc(c.verb + " " + c.label + " · " + c.desc) + '</title><rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="2"/><text class="vb" x="14" y="' + ty + '">' + esc(c.verb) + '</text><text x="' + fx(24 + tw(c.verb, MONO_S)) + '" y="' + ty + '">' + esc(c.label) + '</text><g class="badge" style="display:none"><rect/><text/></g>' + dmark(c.d, n.w) + "</g>";
      } else if (n.kind !== "fn") {
        s += groupNode(n, x, y, ty, CRI);
      } else {
        const f = F[n.id], st = sp && sp.get(n.id);
        s += '<g class="gn' + (n.lib ? " lib" : "") + (f.d ? " d-" + f.d : "") + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + "," + fx(y) + ')"><title>' + esc(f.name + " · " + (f.lt ? tr("라이브러리가 부르는 구현: ", "Library-called impl: ") + f.lt + " · " : "") + f.sum) + '</title><rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="2"/><rect x="5" y="7" width="2" height="' + (n.h - 14) + '" rx="0" style="fill:var(--cr' + CRI[f.cr] + ')"/>' + (sp ? '<text class="dn" x="16" y="' + ty + '">' + (st ? st.d : "–") + "</text>" : "") + '<text x="' + (sp ? 36 : 16) + '" y="' + ty + '">' + esc(n.label) + "</text>" + dmark(f.d, n.w) + "</g>";
      }
    }
    return s;
  }
  function renderGraph(keepVP) {
    const svg = $("#gsvg");
    const L = GL = buildLayout(gScope() === "all" ? "all" : cur()), sp = gScope() === "cmd" ? shortest(cur()) : null;
    const hd = [], many = Object.keys(L.pos).length > FADE_LIMIT, onCv = Object.keys(L.pos).length > CANVAS_NODES || L.edges.length > CANVAS_EDGES;
    const cvm = onCv ? { nodes: [], edges: [], clusters: [] } : null;
    let s = (onCv ? '<title id="getip"></title>' : "") + '<g id="vp">';
    s += renderClusters(L, cvm);
    s += renderEdges(L, cvm, hd, many);
    s += renderNodes(L, cvm, sp);
    svg.innerHTML = s + "</g>";
    svg.classList.toggle("many", many);
    svg.classList.toggle("cv", !!cvm);
    const pc = painter();
    pc.setMap(cvm);
    $("#gcv").hidden = !cvm;
    TIP = null;
    renderMini();
    const nodes = [...svg.querySelectorAll(".gn")], badges = [];
    nodes.forEach((g, i) => {
      const b = g.querySelector(".badge");
      if (b) badges.push([i, b]);
    });
    DR = {
      nodes,
      edges: [...svg.querySelectorAll(".ge")],
      hd,
      mini: [...$("#gmini").querySelectorAll(".mini-n")],
      badges,
      ns: nodes.map(() => 0),
      es: hd.map(() => E_NONE),
      ms: nodes.map(() => "mini-n"),
      heads: [...svg.querySelectorAll(".ge + .ah")],
      ahs: svg.querySelector(".ahs"),
      lay: many && !cvm ? arrowLayers(hd) : [],
      looks: "",
      ad: [],
      cv: cvm,
      bl: nodes.map(() => null),
      on: false,
      base: []
    };
    if (cvm) {
      sizeCanvas();
      DR.base = nodes.map(baseClass);
    }
    measured(() => {
      if (keepVP) setVP();
      else initialView();
    });
    applyHighlight();
  }
  var mapHooks = [];
  function edgeTitle(p) {
    if (!GL || !DR || p.firstChild || !p.classList.contains("ge")) return;
    const i = DR.edges.indexOf(p), e = GL.edges[i];
    if (!e) return;
    const t = document.createElementNS("http://www.w3.org/2000/svg", "title");
    t.textContent = edgeText(e);
    p.appendChild(t);
  }
  var edgeText = (e) => nodeName(e.v) + " → " + nodeName(e.w) + (e.cond ? " " + e.cond : "") + (e.n > 1 ? " · " + (isEn() ? e.n.toLocaleString() + " calls" : "호출 " + e.n.toLocaleString() + "개") : "");
  var TIP = null;
  var CELL = 48;
  function tipGrid(L) {
    const seg = [], grid = /* @__PURE__ */ new Map();
    const add = (x0, y0, x1, y1, ei) => {
      const si = seg.length;
      seg.push(x0, y0, x1, y1, ei);
      for (let gx = Math.floor(Math.min(x0, x1) / CELL); gx <= Math.floor(Math.max(x0, x1) / CELL); gx++)
        for (let gy = Math.floor(Math.min(y0, y1) / CELL); gy <= Math.floor(Math.max(y0, y1) / CELL); gy++) {
          const k = gx + "," + gy, c = grid.get(k);
          if (c) c.push(si);
          else grid.set(k, [si]);
        }
    };
    L.edges.forEach((e, ei) => {
      const p = e.pts;
      let x = p[0].x, y = p[0].y;
      if (p.length === 2) {
        add(x, y, p[1].x, p[1].y, ei);
        return;
      }
      for (let i = 1; i < p.length - 1; i++) {
        const last = i === p.length - 2, cx = p[i].x, cy = p[i].y, ex = last ? p[i + 1].x : (p[i].x + p[i + 1].x) / 2, ey = last ? p[i + 1].y : (p[i].y + p[i + 1].y) / 2, sx = x, sy = y;
        for (let j = 1; j <= 6; j++) {
          const t = j / 6, u = 1 - t, nx = u * u * sx + 2 * u * t * cx + t * t * ex, ny = u * u * sy + 2 * u * t * cy + t * t * ey;
          add(x, y, nx, ny, ei);
          x = nx;
          y = ny;
        }
      }
    });
    return { seg, grid };
  }
  function edgeAt(px, py, tol) {
    if (!GL) return -1;
    const T = TIP || (TIP = tipGrid(GL)), seen = /* @__PURE__ */ new Set();
    let best = -1, bd = tol * tol;
    for (let gx = Math.floor((px - tol) / CELL); gx <= Math.floor((px + tol) / CELL); gx++)
      for (let gy = Math.floor((py - tol) / CELL); gy <= Math.floor((py + tol) / CELL); gy++)
        for (const si of T.grid.get(gx + "," + gy) || []) {
          if (seen.has(si)) continue;
          seen.add(si);
          const [x0, y0, x1, y1] = T.seg.slice(si, si + 4), dx = x1 - x0, dy = y1 - y0, l = dx * dx + dy * dy;
          const t = l ? Math.max(0, Math.min(1, ((px - x0) * dx + (py - y0) * dy) / l)) : 0, ex = x0 + t * dx - px, ey = y0 + t * dy - py, d = ex * ex + ey * ey;
          if (d <= bd) {
            bd = d;
            best = T.seg[si + 4];
          }
        }
    return best;
  }
  function edgeTip(svg, e) {
    const t = document.getElementById("getip");
    if (!t || !GL || !DR || !DR.cv) return;
    let s = "";
    if (e && !e.target.closest(".gn")) {
      const r = svg.getBoundingClientRect(), i = edgeAt((e.clientX - r.left - vp.x) / vp.k, (e.clientY - r.top - vp.y) / vp.k, 4 / vp.k);
      if (i >= 0) s = edgeText(GL.edges[i]);
    }
    if (t.textContent !== s) t.textContent = s;
  }
  var ADJ = /* @__PURE__ */ new WeakMap();
  function adjacency(L) {
    let a = ADJ.get(L);
    if (!a) {
      const fwd = {}, rev = {};
      for (const e of L.edges) {
        (fwd[e.v] = fwd[e.v] || []).push(e.w);
        (rev[e.w] = rev[e.w] || []).push(e.v);
      }
      ADJ.set(L, a = { fwd, rev });
    }
    return a;
  }
  function walk(start, adj) {
    const seen = /* @__PURE__ */ new Set(), q = [start];
    while (q.length) {
      const u = q.pop();
      for (const v of adj[u] || []) if (!seen.has(v)) {
        seen.add(v);
        q.push(v);
      }
    }
    seen.delete(start);
    return seen;
  }
  function highlightPaths(L) {
    const S = inspected(), has = !!(S && L.pos[S]), on = gEmph() && has, { fwd, rev } = adjacency(L);
    const up = has && S ? walk(S, rev) : /* @__PURE__ */ new Set(), down = has && S ? walk(S, fwd) : /* @__PURE__ */ new Set();
    const kin = new Map(has && S ? kinship(S).map((k) => [k.c.id, k]) : []);
    return { S, on, up, down, kin };
  }
  function nodeFlags(id, cmdCur, { S, on, up, down }) {
    let flags = id === cmdCur ? N_CUR : 0;
    if (id === S) flags |= N_SEL;
    else if (on) flags |= up.has(id) ? N_UP : down.has(id) ? N_DOWN : N_DIM;
    return flags;
  }
  function edgeState(v, w, { S, on, up, down }) {
    if (!on) return E_NONE;
    if (up.has(v) && (up.has(w) || w === S)) return E_UP;
    if ((v === S || down.has(v)) && (down.has(w) || v === S && w === S)) return E_DOWN;
    return E_DIM;
  }
  function highlightNodes(L, R, paths) {
    const cmdCur = "cmd:" + cur();
    L.nodes.forEach((n, i) => {
      const fl = nodeFlags(n.id, cmdCur, paths);
      const was = R.ns[i];
      if (fl === was) return;
      const g = R.nodes[i], dom = R.cv ? N_SEL | N_CUR : -1;
      for (const [bit, c] of NFLAGS) if ((fl ^ was) & bit & dom) g.classList.toggle(c, !!(fl & bit));
      R.ns[i] = fl;
    });
  }
  function updateBadges(L, R, kin) {
    const set = (el, k, v) => {
      if (el.getAttribute(k) !== v) el.setAttribute(k, v);
    };
    for (const [i, b] of R.badges) {
      const g = R.nodes[i], k = kin.get(L.nodes[i].id.slice(4));
      if (!k) {
        R.bl[i] = null;
        if (b.style.display !== "none") b.style.display = "none";
        continue;
      }
      const label = isEn() ? k.d + (k.d === 1 ? " hop" : " hops") + (k.ind ? " · ind" : "") : k.d + "촌" + (k.ind ? " · 간접" : "");
      b.classList.toggle("ind", !!k.ind);
      if (b.style.display) b.style.display = "";
      const t = b.querySelector("text");
      if (t.textContent === label) {
        const was = R.bl[i];
        if (was) was.ind = !!k.ind;
        continue;
      }
      const w = tw(label, '600 10.5px "JetBrains Mono", ui-monospace, monospace') + 14;
      const bx = +g.querySelector(".box").getAttribute("width") - w + 6, r = b.querySelector("rect");
      R.bl[i] = { label, ind: !!k.ind, x: +fx(bx), w: +fx(w) };
      set(r, "x", fx(bx));
      set(r, "y", "-12");
      set(r, "width", fx(w));
      set(r, "height", "18");
      set(r, "rx", "0");
      set(t, "x", fx(bx + w / 2));
      set(t, "y", "1");
      t.textContent = label;
    }
  }
  function highlightEdges(L, R, paths) {
    let changed = false;
    L.edges.forEach((e, i) => {
      const st = edgeState(e.v, e.w, paths), was = R.es[i];
      if (st === was) return;
      R.es[i] = st;
      changed = true;
      if (R.cv) return;
      const h = R.hd[i], sw = strokeW(h, st);
      R.edges[i].setAttribute("class", h.cls + E_CLASS[st]);
      if (!R.ahs && sw !== strokeW(h, was)) R.heads[i].setAttribute("d", arrow(h, sw));
    });
    R.on = paths.on;
    if (R.ahs && (changed || !R.looks)) drawHeads(R);
  }
  function applyHighlight() {
    if (!GL || !DR || view() !== "graph") return;
    const L = GL, R = DR, paths = highlightPaths(L), { S, on, up, down } = paths;
    highlightNodes(L, R, paths);
    updateBadges(L, R, paths.kin);
    highlightEdges(L, R, paths);
    L.nodes.forEach((n, i) => {
      const id = n.id, c = "mini-n" + (id === S ? " sel" : on && up.has(id) ? " up" : on && down.has(id) ? " down" : "");
      if (c !== R.ms[i]) {
        R.mini[i].setAttribute("class", c);
        R.ms[i] = c;
      }
    });
    for (const h of mapHooks) h();
    if (R.cv) paint();
  }
  function drawHeads(R) {
    const parts = /* @__PURE__ */ new Map(), cls = /* @__PURE__ */ new Map();
    R.hd.forEach((h, i) => {
      const st = R.es[i], c = headColor(h, st), key = E_ORDER[st] + c + "." + R.lay[i];
      const p = parts.get(key);
      if (p) p.push(arrow(h, strokeW(h, st)));
      else {
        parts.set(key, [arrow(h, strokeW(h, st))]);
        cls.set(key, "ah mk-" + c + (st === E_DIM ? " dim" : ""));
      }
    });
    const keys = [...parts.keys()].sort(), looks = keys.join(" ") || " ", ds = keys.map((k) => parts.get(k).join(""));
    const g = R.ahs;
    if (looks !== R.looks) g.innerHTML = keys.map((k, j) => '<path class="' + cls.get(k) + '" d="' + ds[j] + '"/>').join("");
    else ds.forEach((d, j) => {
      if (d !== R.ad[j]) g.children[j].setAttribute("d", d);
    });
    R.looks = looks;
    R.ad = ds;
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
    for (const n of GL.nodes) s += '<rect class="mini-n" data-id="' + esc(n.id) + '" x="' + fx(n.x - n.w / 2) + '" y="' + fx(n.y - n.h / 2) + '" width="' + fx(n.w) + '" height="' + n.h + '" rx="0"/>';
    m.innerHTML = s + '<rect class="mini-vp" id="minivp"/>';
  }
  var BOX = null;
  function measured(f) {
    if (BOX) {
      f();
      return;
    }
    BOX = $("#gsvg").getBoundingClientRect();
    try {
      f();
    } finally {
      BOX = null;
    }
  }
  var mapBox = () => BOX || $("#gsvg").getBoundingClientRect();
  function updateMiniVP() {
    const r = mapBox(), v = document.getElementById("minivp");
    if (!v || !r.width) return;
    v.setAttribute("x", fx(-vp.x / vp.k));
    v.setAttribute("y", fx(-vp.y / vp.k));
    v.setAttribute("width", fx(r.width / vp.k));
    v.setAttribute("height", fx(r.height / vp.k));
  }
  function centerOn(gx, gy, k) {
    const r = mapBox();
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
    const seen = walk(id, adjacency(GL).rev);
    seen.add(id);
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const s of seen) {
      const n = GL.pos[s];
      x0 = Math.min(x0, n.x - n.w / 2);
      x1 = Math.max(x1, n.x + n.w / 2);
      y0 = Math.min(y0, n.y - n.h / 2);
      y1 = Math.max(y1, n.y + n.h / 2);
    }
    const r = mapBox();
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
    askPaint();
  }
  function fit() {
    if (!GL) return;
    measured(() => {
      const r = mapBox();
      if (!r.width || !GL) return;
      const k = Math.min(r.width / GL.w, r.height / GL.h, 1.15);
      vp = { k, x: (r.width - GL.w * k) / 2, y: (r.height - GL.h * k) / 2 };
      setVP();
    });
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
    if (n) measured(() => centerOn(n.x, n.y, Math.max(vp.k, 0.85)));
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
    new ResizeObserver(([en]) => {
      const { width, height } = en.contentRect, px = (v) => width && height ? v + "px" : "";
      if (svg.style.width !== px(width)) svg.style.width = px(width);
      if (svg.style.height !== px(height)) svg.style.height = px(height);
      if (DR && DR.cv && sizeCanvas()) paint();
    }).observe(svg.parentElement);
    const restyle = () => {
      if (PAINTER) {
        PAINTER.restyle();
        askPaint();
      }
    };
    if (window.matchMedia) window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", restyle);
    new MutationObserver(restyle).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    MO = new MutationObserver((recs) => {
      if (syncBase(recs)) askPaint();
    });
    MO.observe(svg, { attributes: true, attributeFilter: ["class"], subtree: true });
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
    svg.addEventListener("pointerover", (e) => edgeTitle(e.target));
    svg.addEventListener("pointermove", (e) => {
      if (!dn || !dn.moved) edgeTip(svg, e);
    });
    svg.addEventListener("pointerleave", () => edgeTip(svg, null));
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
    if (!snap().CMD[id]) return;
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
    if (cur() && shortest(cur()).has(id)) reveal(cur(), id, true);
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
  function setScope(scope) {
    setGScope(scope);
    $2("#gs-cmd").setAttribute("aria-pressed", String(scope === "cmd"));
    $2("#gs-all").setAttribute("aria-pressed", String(scope === "all"));
  }
  var viewHooks = [];
  function setView(v, scope) {
    setViewSignal(v);
    if (scope) setScope(snap().CMDS.length ? scope : "all");
    const s = gScope();
    $2("#vt-tree").setAttribute("aria-selected", String(v === "tree"));
    $2("#vt-graph").setAttribute("aria-selected", String(v === "graph"));
    $2("#vt-impact").setAttribute("aria-selected", String(v === "impact"));
    $2("#treeview").hidden = v !== "tree";
    $2("#graphview").hidden = v !== "graph";
    $2("#impactview").hidden = v !== "impact";
    $2("#chead").hidden = v === "impact";
    $2("#chead").classList.toggle("compact", v === "graph");
    try {
      history.replaceState(null, "", "#" + (v === "tree" ? "tree" : v === "impact" ? "impact" : s === "all" ? "graph-all" : "graph"));
    } catch {
    }
    if (v === "graph") requestAnimationFrame(() => renderGraph(false));
    else if (v === "tree") markSelected(inspected());
    for (const h of viewHooks) h(v);
  }
  var chooseDepth = (d) => setDepth(d, inspected());
  function graphPick(id) {
    if (id.indexOf("cmd:") === 0) return selectCmd(id.slice(4));
    if (id.indexOf("more:") === 0) return expandMap();
    if (id.indexOf("cr:") === 0 || id.indexOf("grp:") === 0) return;
    if (cur() && shortest(cur()).has(id)) reveal(cur(), id, false);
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
    let c = s.CMD[cur()] ? cur() : s.CMDS[0]?.id ?? "";
    const i = inspected();
    let target = i && s.F[i] ? i : null;
    if (focusChange && d) {
      const first = d.impact.find((x) => x.kind !== "new") || d.impact[0];
      if (first) {
        c = first.c.id;
        target = first.via;
      }
    }
    if (!target || !s.F[target]) target = s.CMD[c]?.root ?? Object.keys(s.F)[0] ?? "";
    batch(() => {
      setSnap(s);
      setDiff(d);
      setCur(c);
      setInspected(target);
      if (!c) setScope("all");
    });
    renderTree();
    if (c && shortest(c).has(target)) reveal(c, target, false);
    else if (target) inspect(target);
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
      setCur(s.CMD[cur()] ? cur() : s.CMDS[0]?.id ?? "");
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
    const pre = $2("#ncmd"), txt = pre.textContent || "", sel2 = () => {
      getSelection()?.selectAllChildren(pre);
    };
    try {
      navigator.clipboard.writeText(txt).then(() => {
        btn.textContent = tr("복사됨", "Copied");
        setTimeout(() => {
          btn.textContent = tr("복사", "Copy");
        }, 1400);
      }, sel2);
    } catch {
      sel2();
    }
  }

  // src/app/chart.tsx
  var _tmpl$7 = /* @__PURE__ */ template(`<span class="sc-fn missing">`);
  var _tmpl$22 = /* @__PURE__ */ template(`<button type=button>`);
  var _tmpl$32 = /* @__PURE__ */ template(`<small>`);
  var _tmpl$42 = /* @__PURE__ */ template(`<section class=sc-sel><h3><span class=sc-act></span> <!> → `);
  var _tmpl$52 = /* @__PURE__ */ template(`<div class=sc-fns>`);
  var _tmpl$62 = /* @__PURE__ */ template(`<p class=explain>`);
  var _tmpl$72 = /* @__PURE__ */ template(`<p class=empty>`);
  var _tmpl$8 = /* @__PURE__ */ template(`<section class=sc-sel><h3></h3><div class=sc-list>`);
  var _tmpl$9 = /* @__PURE__ */ template(`<button type=button><span class=sc-act>`);
  var _tmpl$0 = /* @__PURE__ */ template(`<p class="explain sc-hint">`);
  var _tmpl$1 = /* @__PURE__ */ template(`<section><h3 class=sh><span></span><span></span></h3><div class=sc-table>`);
  var _tmpl$10 = /* @__PURE__ */ template(`<div class=sc-row><span class=sc-act></span><span class=sc-n></span><div class=sc-fns>`);
  var _tmpl$11 = /* @__PURE__ */ template(`<span class=empty>`);
  var _tmpl$12 = /* @__PURE__ */ template(`<p class=sc-warn>: `);
  var _tmpl$13 = /* @__PURE__ */ template(`<p class=sc-lib>: `);
  var _tmpl$14 = /* @__PURE__ */ template(`<section><h3 class=sh><span></span></h3><ol class=sc-bugs></ol><button type=button class=sc-go id=sc-bugmap>`);
  var _tmpl$15 = /* @__PURE__ */ template(`<p class=sc-warn>report.md: <b class=mono></b> `);
  var _tmpl$16 = /* @__PURE__ */ template(`<li><button type=button><span class=sc-act></span> → `);
  var _tmpl$17 = /* @__PURE__ */ template(`<span class=sc-test>`);
  var _tmpl$18 = /* @__PURE__ */ template(`<section><h3 class=sh><span></span></h3><div class=sc-table>`);
  var _tmpl$19 = /* @__PURE__ */ template(`<section class=sc-insp><h3 class=sh><span></span><span></span></h3><p class=explain>`);
  var _tmpl$20 = /* @__PURE__ */ template(`<div class=sc-list>`);
  var _tmpl$21 = /* @__PURE__ */ template(`<button type=button><span class=sc-act></span> → `);
  var _tmpl$222 = /* @__PURE__ */ template(`<small class=sc-bugtag>`);
  var chart = () => ctx().DATA.statechart;
  var [sel, setSel] = createSignal(null);
  var [selState, setSelState] = createSignal(null);
  var [bugOn, setBugOn] = createSignal(false);
  var actionOf = (sc, name) => sc.actions.find((a) => a.name === name);
  var stateOf = (sc, id) => sc.states.find((s) => s.id === id);
  var short = (sc, id) => {
    const s = stateOf(sc, id);
    return s ? s.label.split("\n").join(", ") : id;
  };
  function bugSteps(sc) {
    const b = sc.bug;
    if (!b) return [];
    return b.actions.map((a, i) => sc.transitions.findIndex((t) => t.from === b.states[i] && t.to === b.states[i + 1] && t.action === a));
  }
  var fnsOfActions = (sc, names) => [...new Set(names.flatMap((n) => (actionOf(sc, n) || {
    functions: []
  }).functions))];
  function marked() {
    const sc = chart(), i = sel();
    if (!sc) return {
      impl: /* @__PURE__ */ new Set(),
      bug: /* @__PURE__ */ new Set()
    };
    return {
      impl: new Set(i === null ? [] : fnsOfActions(sc, [sc.transitions[i].action])),
      bug: new Set(bugOn() && sc.bug ? fnsOfActions(sc, sc.bug.actions) : [])
    };
  }
  function showOnMap(fns) {
    const S = snap(), have = fns.filter((f) => S.F[f]);
    if (!have.length) return false;
    const score = /* @__PURE__ */ new Map();
    for (const f of have) for (const k of ENG.kinship(S, f)) score.set(k.c.id, (score.get(k.c.id) || 0) + 1);
    let best = null, n = 0;
    for (const c of S.CMDS) {
      const s = score.get(c.id) || 0;
      if (s > n) {
        n = s;
        best = c.id;
      }
    }
    if (best) {
      const sp = ENG.shortest(S, best), target = have.find((f) => sp.has(f));
      reveal(best, target, false);
      setView("graph", "cmd");
    } else {
      inspect(have[0]);
      setView("graph", "all");
    }
    return true;
  }
  function pickTransition(i, toMap = true) {
    const sc = chart();
    if (!sc) return;
    setSel(i);
    setSelState(null);
    drawMarks();
    if (toMap) showOnMap(fnsOfActions(sc, [sc.transitions[i].action]));
  }
  function openTransition(i) {
    setSel(i);
    setSelState(null);
    setView("chart");
  }
  function markMap() {
    const svg = document.getElementById("gsvg");
    if (!svg) return;
    const {
      impl,
      bug
    } = marked();
    svg.querySelectorAll(".gn").forEach((g) => {
      const id = g.dataset.id || "";
      g.classList.toggle("sc-impl", impl.has(id));
      g.classList.toggle("sc-bug", bug.has(id));
    });
    const lg = document.getElementById("sc-lg");
    if (lg) lg.hidden = !impl.size && !bug.size;
  }
  var LAID = null;
  var MONO2 = '500 12px "JetBrains Mono", ui-monospace, monospace';
  var mctx2 = document.createElement("canvas").getContext("2d");
  var tw2 = (s) => {
    if (!mctx2) return s.length * 7.3;
    mctx2.font = MONO2;
    return mctx2.measureText(s).width || s.length * 7.3;
  };
  var fx2 = (v) => v.toFixed(1);
  function lay(sc) {
    if (LAID) return LAID;
    const idx = new Map(sc.states.map((s, i) => [s.id, i]));
    const rank = sc.states.map(() => -1);
    let q = sc.states.map((s, i) => s.init ? i : -1).filter((i) => i >= 0);
    if (!q.length && sc.states.length) q = [0];
    for (const i of q) rank[i] = 0;
    while (q.length) {
      const next = [];
      for (const i of q) for (const t of sc.transitions) if (t.from === sc.states[i].id) {
        const j = idx.get(t.to);
        if (j !== void 0 && rank[j] < 0) {
          rank[j] = rank[i] + 1;
          next.push(j);
        }
      }
      q = next;
    }
    const deepest = Math.max(0, ...rank);
    const nodes = sc.states.map((s, i) => {
      const lines = s.label.split("\n");
      return [Math.max(...lines.map((l) => tw2(l))) + 28, lines.length * 17 + 16, rank[i] < 0 ? deepest + 1 : rank[i], 0];
    });
    const edges = sc.transitions.map((t) => [idx.get(t.from) ?? 0, idx.get(t.to) ?? 0]);
    const p = ENG.layout(nodes, edges, 1);
    const out = {
      nodes: /* @__PURE__ */ new Map(),
      edges: [],
      w: p.w,
      h: p.h
    };
    sc.states.forEach((s, i) => out.nodes.set(s.id, {
      x: p.nodes[i][0],
      y: p.nodes[i][1],
      w: nodes[i][0],
      h: nodes[i][1]
    }));
    for (const e of p.edges) {
      const pts = [];
      for (let j = 0; j < e.length; j += 2) pts.push({
        x: e[j],
        y: e[j + 1]
      });
      out.edges.push(pts);
    }
    spread(sc, out);
    return LAID = out;
  }
  function spread(sc, out) {
    const groups = /* @__PURE__ */ new Map();
    sc.transitions.forEach((t, i) => {
      if (t.from === t.to || !out.edges[i] || out.edges[i].length < 2) return;
      const k = t.from < t.to ? t.from + "\n" + t.to : t.to + "\n" + t.from;
      const g = groups.get(k);
      if (g) g.push(i);
      else groups.set(k, [i]);
    });
    for (const [k, g] of groups) {
      if (g.length < 2) continue;
      const [ia, ib] = k.split("\n"), A = out.nodes.get(ia), B = out.nodes.get(ib);
      if (!A || !B) continue;
      const [nx, ny] = Math.abs(B.y - A.y) > 1 ? [1, 0] : [0, 1];
      const lines = g.map((i) => {
        const p = out.edges[i].map((q) => ({
          ...q
        }));
        const back = sc.transitions[i].from !== ia;
        return {
          i,
          back,
          p: back ? p.reverse() : p
        };
      });
      const side = (p) => (p[0].x + p[p.length - 1].x) / 2 * nx + (p[0].y + p[p.length - 1].y) / 2 * ny;
      lines.sort((a, b) => side(a.p) - side(b.p) || a.i - b.i);
      const gap = Math.min(90, Math.max(...g.map((i) => tw2(sc.transitions[i].action) + 16)) + 8);
      lines.forEach((l, j) => {
        const o = (j - (g.length - 1) / 2) * gap, p = l.p, last = p.length - 1;
        const a = p[0], b = p[last];
        let q;
        if (p.length <= 5) q = [a, {
          x: (a.x + b.x) / 2 + nx * 2 * o,
          y: (a.y + b.y) / 2 + ny * 2 * o
        }, b];
        else q = [a, ...p.slice(1, last).map((v) => ({
          x: v.x + nx * o,
          y: v.y + ny * o
        })), b];
        out.edges[l.i] = l.back ? q.reverse() : q;
      });
    }
  }
  function pathD2(p) {
    let d = "M" + fx2(p[0].x) + "," + fx2(p[0].y);
    if (p.length === 2) return d + "L" + fx2(p[1].x) + "," + fx2(p[1].y);
    for (let i = 1; i < p.length - 1; i++) {
      const last = i === p.length - 2, ex = last ? p[i + 1].x : (p[i].x + p[i + 1].x) / 2, ey = last ? p[i + 1].y : (p[i].y + p[i + 1].y) / 2;
      d += "Q" + fx2(p[i].x) + "," + fx2(p[i].y) + " " + fx2(ex) + "," + fx2(ey);
    }
    return d;
  }
  function mid(p) {
    const k = p.length;
    return k % 2 ? p[(k - 1) / 2] : {
      x: (p[k / 2 - 1].x + p[k / 2].x) / 2,
      y: (p[k / 2 - 1].y + p[k / 2].y) / 2
    };
  }
  function drawChart() {
    const sc = chart(), svg = document.getElementById("scsvg");
    if (!sc || !svg) return;
    const L = lay(sc);
    let s = '<defs><marker id="sc-ar" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" class="sc-mk"/></marker><marker id="sc-ar-on" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" class="sc-mk-on"/></marker></defs>';
    let labels = "";
    sc.transitions.forEach((t, i) => {
      const p = L.edges[i];
      if (!p || p.length < 2) return;
      const m = mid(p), w = tw2(t.action) + 16, title = "<title>" + esc(t.action + ": " + short(sc, t.from) + " → " + short(sc, t.to)) + "</title>";
      s += '<g class="st" data-t="' + i + '">' + title + '<path class="st-hit" d="' + pathD2(p) + '"/><path class="st-line" d="' + pathD2(p) + '" marker-end="url(#sc-ar)"/></g>';
      labels += '<g class="st stl" data-t="' + i + '" data-w="' + fx2(w) + '" tabindex="0" role="button" transform="translate(' + fx2(m.x) + "," + fx2(m.y) + ')">' + title + '<rect class="st-lb" x="' + fx2(-w / 2) + '" y="-10" width="' + fx2(w) + '" height="20" rx="0"/><text y="4" text-anchor="middle">' + esc(t.action) + "</text></g>";
    });
    for (const st of sc.states) {
      const n = L.nodes.get(st.id);
      if (!n) continue;
      const x = n.x - n.w / 2, y = n.y - n.h / 2;
      s += '<g class="ss' + (st.init ? " init" : "") + '" data-s="' + esc(st.id) + '" tabindex="0" role="button" transform="translate(' + fx2(x) + "," + fx2(y) + ')"><title>' + esc((st.init ? tr("시작 상태 · ", "Initial state · ") : "") + short(sc, st.id)) + "</title>" + (st.init ? '<circle class="ss-start" cx="' + fx2(n.w / 2) + '" cy="-24" r="6"/><path class="ss-startline" d="M' + fx2(n.w / 2) + ",-18 L" + fx2(n.w / 2) + ',-3" marker-end="url(#sc-ar)"/>' : "") + '<rect class="box" width="' + fx2(n.w) + '" height="' + fx2(n.h) + '" rx="2"/>' + st.label.split("\n").map((l, j) => '<text x="14" y="' + (22 + j * 17) + '">' + esc(l) + "</text>").join("") + "</g>";
    }
    svg.setAttribute("viewBox", "0 0 " + fx2(L.w) + " " + fx2(L.h));
    svg.setAttribute("width", fx2(L.w));
    svg.setAttribute("height", fx2(L.h));
    svg.innerHTML = s + labels;
    placeLabels(svg, L);
    drawMarks();
  }
  function placeLabels(svg, L) {
    const boxes = [...L.nodes.values()].map((n) => ({
      x: n.x - n.w / 2 - 2,
      y: n.y - n.h / 2 - 2,
      w: n.w + 4,
      h: n.h + 4
    }));
    const hits = (b) => boxes.some((o) => b.x < o.x + o.w && o.x < b.x + b.w && b.y < o.y + o.h && o.y < b.y + b.h);
    svg.querySelectorAll(".stl").forEach((g) => {
      const line = svg.querySelector('.st:not(.stl)[data-t="' + g.dataset.t + '"] .st-line'), w = Number(g.dataset.w);
      if (!line || typeof line.getTotalLength !== "function") return;
      const len = line.getTotalLength();
      let spot = null, first = null;
      for (const dx of [0, -(w / 2 + 6), w / 2 + 6]) {
        for (const f of [0.5, 0.42, 0.58, 0.34, 0.66, 0.26, 0.74, 0.18, 0.82]) {
          const q = line.getPointAtLength(len * f), p = {
            x: q.x + dx,
            y: q.y
          }, b = {
            x: p.x - w / 2,
            y: p.y - 10,
            w,
            h: 20
          };
          if (!first) first = p;
          if (!hits(b)) {
            spot = p;
            break;
          }
        }
        if (spot) break;
      }
      const at = spot || first;
      if (!at) return;
      g.setAttribute("transform", "translate(" + fx2(at.x) + "," + fx2(at.y) + ")");
      boxes.push({
        x: at.x - w / 2 - 2,
        y: at.y - 12,
        w: w + 4,
        h: 24
      });
    });
  }
  function drawMarks() {
    const sc = chart(), svg = document.getElementById("scsvg");
    if (!sc || !svg) return;
    const i = sel(), steps = new Set(bugOn() ? bugSteps(sc) : []), bugStates = new Set(bugOn() && sc.bug ? sc.bug.states : []);
    const last = bugOn() && sc.bug ? sc.bug.states[sc.bug.states.length - 1] : null;
    svg.querySelectorAll(".st").forEach((g) => {
      const k = Number(g.dataset.t), on = k === i;
      g.classList.toggle("on", on);
      g.classList.toggle("bug", steps.has(k));
      const line = g.querySelector(".st-line");
      if (line) line.setAttribute("marker-end", "url(#sc-ar" + (on || steps.has(k) ? "-on" : "") + ")");
    });
    svg.querySelectorAll(".ss").forEach((g) => {
      const id = g.dataset.s || "";
      g.classList.toggle("on", id === selState());
      g.classList.toggle("bug", bugStates.has(id));
      g.classList.toggle("bad", id === last);
    });
  }
  function FnButton(p) {
    const f = snap().F[p.id];
    if (!f) return (() => {
      var _el$ = _tmpl$7();
      insert(_el$, () => p.id);
      createRenderEffect(() => setAttribute(_el$, "title", tr("이 스냅샷에 없는 함수", "Function not in this snapshot")));
      return _el$;
    })();
    return (() => {
      var _el$2 = _tmpl$22();
      _el$2.$$click = () => showOnMap([p.id]);
      insert(_el$2, () => f.name, null);
      insert(_el$2, (() => {
        var _c$ = memo(() => !!p.off);
        return () => _c$() ? (() => {
          var _el$3 = _tmpl$32();
          insert(_el$3, () => tr("경로 밖", "Off path"));
          return _el$3;
        })() : memo(() => !!p.lib)() ? (() => {
          var _el$4 = _tmpl$32();
          insert(_el$4, () => tr("라이브러리가 부름", "Library-called"));
          return _el$4;
        })() : null;
      })(), null);
      createRenderEffect((_p$) => {
        var _v$ = "sc-fn" + (p.off ? " off" : p.lib ? " lib" : ""), _v$2 = p.id, _v$3 = f.sum;
        _v$ !== _p$.e && className(_el$2, _p$.e = _v$);
        _v$2 !== _p$.t && setAttribute(_el$2, "data-scfn", _p$.t = _v$2);
        _v$3 !== _p$.a && setAttribute(_el$2, "title", _p$.a = _v$3);
        return _p$;
      }, {
        e: void 0,
        t: void 0,
        a: void 0
      });
      return _el$2;
    })();
  }
  function chartSelection(sc, t, st, off, lib) {
    return t ? (() => {
      var _el$5 = _tmpl$42(), _el$6 = _el$5.firstChild, _el$7 = _el$6.firstChild, _el$8 = _el$7.nextSibling, _el$0 = _el$8.nextSibling, _el$9 = _el$0.nextSibling;
      insert(_el$7, () => t.action);
      insert(_el$6, () => short(sc, t.from), _el$0);
      insert(_el$6, () => short(sc, t.to), null);
      insert(_el$5, () => {
        const a = actionOf(sc, t.action);
        return a && a.functions.length ? [memo(() => memo(() => !!a.note)() ? (() => {
          var _el$11 = _tmpl$62();
          insert(_el$11, () => a.note);
          return _el$11;
        })() : null), (() => {
          var _el$1 = _tmpl$52();
          insert(_el$1, () => a.functions.map((id) => createComponent(FnButton, {
            id,
            get off() {
              return off(id);
            },
            get lib() {
              return lib(id);
            }
          })));
          return _el$1;
        })(), (() => {
          var _el$10 = _tmpl$62();
          insert(_el$10, () => tr("함수를 누르면 그 함수가 있는 그래프 지도로 갑니다. 전이를 누르면 구현 함수 전부가 지도에 표시됩니다.", "Click a function to jump to it on the graph map. Selecting a transition highlights all its implementing functions."));
          return _el$10;
        })()] : (() => {
          var _el$12 = _tmpl$72();
          insert(_el$12, () => tr("trace.json에 이 action을 구현하는 함수가 없습니다.", "No implementing functions mapped for this action in trace.json."));
          return _el$12;
        })();
      }, null);
      return _el$5;
    })() : st ? (() => {
      var _el$13 = _tmpl$8(), _el$14 = _el$13.firstChild, _el$15 = _el$14.nextSibling;
      insert(_el$14, () => short(sc, st));
      insert(_el$15, () => sc.transitions.map((x, k) => x.from === st || x.to === st ? (() => {
        var _el$16 = _tmpl$9(), _el$17 = _el$16.firstChild;
        _el$16.$$click = () => pickTransition(k, false);
        setAttribute(_el$16, "data-sct", k);
        insert(_el$17, () => x.action);
        insert(_el$16, (() => {
          var _c$2 = memo(() => x.from === st);
          return () => _c$2() ? "→ " + short(sc, x.to) : "← " + short(sc, x.from);
        })(), null);
        return _el$16;
      })() : null));
      return _el$13;
    })() : (() => {
      var _el$18 = _tmpl$0();
      insert(_el$18, () => tr("전이(화살표의 action 이름)를 누르면 구현 함수가 그래프 지도에 표시됩니다. 상태를 누르면 드나드는 전이가 보입니다.", "Click a transition label to mark its implementing functions on the graph map. Click a state to list incoming/outgoing transitions."));
      return _el$18;
    })();
  }
  function ChartPanel() {
    return memo(() => {
      const sc = chart();
      if (!sc) return null;
      const S = snap(), i = sel(), st = selState(), t = i === null ? null : sc.transitions[i];
      const how = (id) => S.F[id] ? ENG.reached(S, id) : null;
      const off = (id) => how(id) === "nowhere", lib = (id) => {
        const r = how(id);
        return r === "library" || r === "underLibrary";
      };
      const unmapped = sc.actions.filter((a) => !a.functions.length), unused = sc.actions.filter((a) => !sc.transitions.some((x) => x.action === a.name));
      const offPath = sc.actions.filter((a) => a.functions.some(off)), libPath = sc.actions.filter((a) => a.functions.some(lib));
      const steps = bugSteps(sc);
      return [memo(() => chartSelection(sc, t, st, off, lib)), (() => {
        var _el$19 = _tmpl$1(), _el$20 = _el$19.firstChild, _el$21 = _el$20.firstChild, _el$22 = _el$21.nextSibling, _el$23 = _el$20.nextSibling;
        insert(_el$21, () => tr("action과 구현 함수", "Actions & Implementations"));
        insert(_el$22, () => sc.actions.length);
        insert(_el$23, createComponent(For, {
          get each() {
            return sc.actions;
          },
          children: (a) => (() => {
            var _el$24 = _tmpl$10(), _el$25 = _el$24.firstChild, _el$26 = _el$25.nextSibling, _el$27 = _el$26.nextSibling;
            insert(_el$25, () => a.name);
            insert(_el$26, (() => {
              var _c$7 = memo(() => !!isEn());
              return () => _c$7() ? sc.transitions.filter((x) => x.action === a.name).length + " trans" : "전이 " + sc.transitions.filter((x) => x.action === a.name).length;
            })());
            insert(_el$27, (() => {
              var _c$8 = memo(() => !!a.functions.length);
              return () => _c$8() ? a.functions.map((id) => createComponent(FnButton, {
                id,
                get off() {
                  return off(id);
                },
                get lib() {
                  return lib(id);
                }
              })) : (() => {
                var _el$28 = _tmpl$11();
                insert(_el$28, () => tr("구현 함수 없음", "Unmapped"));
                return _el$28;
              })();
            })());
            return _el$24;
          })()
        }));
        insert(_el$19, (() => {
          var _c$3 = memo(() => !!unmapped.length);
          return () => _c$3() ? (() => {
            var _el$29 = _tmpl$12(), _el$30 = _el$29.firstChild;
            insert(_el$29, () => tr("구현 함수가 없는 action ", "Unmapped actions ") + unmapped.length, _el$30);
            insert(_el$29, () => unmapped.map((a) => a.name).join(", "), null);
            return _el$29;
          })() : null;
        })(), null);
        insert(_el$19, (() => {
          var _c$4 = memo(() => !!offPath.length);
          return () => _c$4() ? (() => {
            var _el$31 = _tmpl$12(), _el$32 = _el$31.firstChild;
            insert(_el$31, () => tr("어느 커맨드에서도 닿지 않는 함수가 있는 action ", "Actions with unreachable functions ") + offPath.length, _el$32);
            insert(_el$31, () => offPath.map((a) => a.name + " (" + a.functions.filter(off).map((id) => S.F[id].name).join(", ") + ")").join(", "), null);
            return _el$31;
          })() : null;
        })(), null);
        insert(_el$19, (() => {
          var _c$5 = memo(() => !!libPath.length);
          return () => _c$5() ? (() => {
            var _el$33 = _tmpl$13(), _el$34 = _el$33.firstChild;
            insert(_el$33, () => tr("어느 커맨드에서도 닿지 않고 라이브러리 코드가 부르는 함수가 있는 action ", "Actions with library-called functions ") + libPath.length, _el$34);
            insert(_el$33, () => libPath.map((a) => a.name + " (" + a.functions.filter(lib).map((id) => S.F[id].name).join(", ") + ")").join(", "), null);
            return _el$33;
          })() : null;
        })(), null);
        insert(_el$19, (() => {
          var _c$6 = memo(() => !!unused.length);
          return () => _c$6() ? (() => {
            var _el$35 = _tmpl$12(), _el$36 = _el$35.firstChild;
            insert(_el$35, () => tr("전이가 없는 action ", "Actions without transitions ") + unused.length, _el$36);
            insert(_el$35, () => unused.map((a) => a.name).join(", "), null);
            return _el$35;
          })() : null;
        })(), null);
        return _el$19;
      })(), memo(() => memo(() => !!sc.bug)() ? (() => {
        var _el$37 = _tmpl$14(), _el$38 = _el$37.firstChild, _el$39 = _el$38.firstChild, _el$40 = _el$38.nextSibling, _el$41 = _el$40.nextSibling;
        insert(_el$39, () => tr("버그 경로", "Bug Trace"));
        insert(_el$37, (() => {
          var _c$9 = memo(() => !!sc.bug.invariant);
          return () => _c$9() ? (() => {
            var _el$42 = _tmpl$15(), _el$43 = _el$42.firstChild, _el$44 = _el$43.nextSibling, _el$45 = _el$44.nextSibling;
            insert(_el$44, () => sc.bug.invariant);
            insert(_el$42, (() => {
              var _c$0 = memo(() => !!isEn());
              return () => _c$0() ? "violated in " + sc.bug.actions.length + " steps" : "위반까지 " + sc.bug.actions.length + "단계";
            })(), null);
            return _el$42;
          })() : null;
        })(), _el$40);
        insert(_el$40, () => sc.bug.actions.map((a, k) => (() => {
          var _el$46 = _tmpl$16(), _el$47 = _el$46.firstChild, _el$48 = _el$47.firstChild, _el$49 = _el$48.nextSibling;
          _el$47.$$click = () => {
            setBugOn(true);
            if (steps[k] >= 0) pickTransition(steps[k], false);
            else drawMarks();
          };
          setAttribute(_el$47, "data-scbug", k);
          insert(_el$48, a);
          insert(_el$47, () => short(sc, sc.bug.states[k]), _el$49);
          insert(_el$47, () => short(sc, sc.bug.states[k + 1]), null);
          return _el$46;
        })()));
        _el$41.$$click = () => {
          setBugOn(true);
          drawMarks();
          showOnMap(fnsOfActions(sc, sc.bug.actions));
        };
        insert(_el$41, () => tr("버그 경로의 함수를 그래프 지도에서 보기", "Show bug trace functions on graph map"));
        return _el$37;
      })() : null), memo(() => memo(() => !!(sc.invariants && sc.invariants.length))() ? (() => {
        var _el$50 = _tmpl$1(), _el$51 = _el$50.firstChild, _el$52 = _el$51.firstChild, _el$53 = _el$52.nextSibling, _el$54 = _el$51.nextSibling;
        insert(_el$52, () => tr("규칙(INVARIANT)", "Invariants"));
        insert(_el$53, () => sc.invariants.length);
        insert(_el$54, () => sc.invariants.map((v) => (() => {
          var _el$55 = _tmpl$10(), _el$56 = _el$55.firstChild, _el$57 = _el$56.nextSibling, _el$58 = _el$57.nextSibling;
          insert(_el$56, () => v.name);
          insert(_el$58, () => (v.functions || []).map((id) => createComponent(FnButton, {
            id
          })), null);
          insert(_el$58, () => (v.tests || []).map((n) => (() => {
            var _el$59 = _tmpl$17();
            insert(_el$59, n);
            return _el$59;
          })()), null);
          insert(_el$58, (() => {
            var _c$1 = memo(() => !!(!(v.functions || []).length && !(v.tests || []).length));
            return () => _c$1() ? (() => {
              var _el$60 = _tmpl$11();
              insert(_el$60, () => tr("검사 함수나 테스트 없음", "No check function or test"));
              return _el$60;
            })() : null;
          })(), null);
          return _el$55;
        })()));
        return _el$50;
      })() : null), memo(() => memo(() => !!(sc.variables && sc.variables.length))() ? (() => {
        var _el$61 = _tmpl$18(), _el$62 = _el$61.firstChild, _el$63 = _el$62.firstChild, _el$64 = _el$62.nextSibling;
        insert(_el$63, () => tr("상태 변수", "State Variables"));
        insert(_el$64, () => sc.variables.map((v) => (() => {
          var _el$65 = _tmpl$10(), _el$66 = _el$65.firstChild, _el$67 = _el$66.nextSibling, _el$68 = _el$67.nextSibling;
          insert(_el$66, () => v.name);
          insert(_el$68, (() => {
            var _c$10 = memo(() => !!(v.maps || []).length);
            return () => _c$10() ? (v.maps || []).map((m) => (() => {
              var _el$69 = _tmpl$17();
              insert(_el$69, m);
              return _el$69;
            })()) : (() => {
              var _el$70 = _tmpl$11();
              insert(_el$70, () => tr("trace.json에 없음", "Not in trace.json"));
              return _el$70;
            })();
          })());
          return _el$65;
        })()));
        return _el$61;
      })() : null)];
    });
  }
  function ChartSection(p) {
    const sc = chart();
    if (!sc) return null;
    const acts = new Set(sc.actions.filter((a) => a.functions.includes(p.id)).map((a) => a.name));
    const rules = (sc.invariants || []).filter((v) => (v.functions || []).includes(p.id));
    if (!acts.size && !rules.length) return null;
    const steps = new Set(bugSteps(sc));
    return (() => {
      var _el$71 = _tmpl$19(), _el$72 = _el$71.firstChild, _el$73 = _el$72.firstChild, _el$74 = _el$73.nextSibling, _el$75 = _el$72.nextSibling;
      insert(_el$73, () => tr("이 함수가 구현하는 전이", "Transitions Implemented"));
      insert(_el$74, (() => {
        var _c$11 = memo(() => !!acts.size);
        return () => _c$11() ? sc.transitions.filter((t) => acts.has(t.action)).length : 0;
      })());
      insert(_el$71, (() => {
        var _c$12 = memo(() => !!acts.size);
        return () => _c$12() ? (() => {
          var _el$76 = _tmpl$20();
          insert(_el$76, () => sc.transitions.map((t, k) => acts.has(t.action) ? (() => {
            var _el$77 = _tmpl$21(), _el$78 = _el$77.firstChild, _el$79 = _el$78.nextSibling;
            _el$77.$$click = () => openTransition(k);
            setAttribute(_el$77, "data-sctrans", k);
            insert(_el$78, () => t.action);
            insert(_el$77, () => short(sc, t.from), _el$79);
            insert(_el$77, () => short(sc, t.to), null);
            insert(_el$77, (() => {
              var _c$15 = memo(() => !!steps.has(k));
              return () => _c$15() ? (() => {
                var _el$80 = _tmpl$222();
                insert(_el$80, () => tr("버그 경로", "Bug trace"));
                return _el$80;
              })() : null;
            })(), null);
            return _el$77;
          })() : null));
          return _el$76;
        })() : (() => {
          var _el$81 = _tmpl$72();
          insert(_el$81, () => tr("없음", "None"));
          return _el$81;
        })();
      })(), _el$75);
      insert(_el$71, (() => {
        var _c$13 = memo(() => !!rules.length);
        return () => _c$13() ? (() => {
          var _el$82 = _tmpl$62();
          insert(_el$82, () => tr("이 함수가 지키는 규칙: ", "Invariants checked: "), null);
          insert(_el$82, () => rules.map((v) => v.name).join(", "), null);
          return _el$82;
        })() : null;
      })(), _el$75);
      insert(_el$75, (() => {
        var _c$14 = memo(() => !!isEn());
        return () => _c$14() ? "Mapped from trace.json for state chart " + sc.name + "." : "상태 차트 " + sc.name + "의 trace.json 매핑입니다.";
      })());
      return _el$71;
    })();
  }
  var CSS = String.raw`
#chartview { display: flex; flex-direction: column; padding: 0 14px 32px; }
.scwrap { flex: none; position: relative; overflow: auto; border: 1px solid var(--line-strong); background: var(--bg);
  background-image: radial-gradient(circle, var(--grid) 1px, transparent 1px); background-size: 24px 24px;
  max-height: clamp(360px, calc(100vh - 340px), 900px); }
#scsvg { display: block; margin: 0 auto; }
.ss { cursor: pointer; }
.ss .box { fill: var(--panel); stroke: var(--line-strong); stroke-width: 1.2; }
.ss.init .box { stroke: var(--fg); stroke-width: 2; }
.ss text { fill: var(--fg); font: 500 12px var(--f-mono); }
.ss:hover .box, .ss:focus-visible .box { stroke: var(--fg); stroke-width: 1.8; }
.ss:focus { outline: none; }
.ss.on .box { fill: var(--inv-bg); stroke: var(--inv-bg); stroke-width: 2; }
.ss.on text { fill: var(--inv-fg); }
.ss.bug .box { stroke: var(--d-del); stroke-width: 2.2; }
.ss.bad .box { fill: var(--d-del-soft); }
.ss-start { fill: var(--fg); }
.ss-startline { stroke: var(--fg); stroke-width: 1.3; fill: none; }
.st { cursor: pointer; }
.st:focus { outline: none; }
.st-hit { fill: none; stroke: transparent; stroke-width: 12; }
.st-line { fill: none; stroke: var(--edge); stroke-width: 1.5; }
.st-lb { fill: var(--panel); stroke: var(--line-strong); }
.st text { fill: var(--fg); font: 500 11.5px var(--f-mono); }
.st:hover .st-line, .st:focus-visible .st-line { stroke: var(--fg); }
.st:hover .st-lb, .st:focus-visible .st-lb { stroke: var(--fg); }
.st.bug .st-line { stroke: var(--d-del); stroke-width: 2.4; }
.st.bug .st-lb { stroke: var(--d-del); fill: var(--d-del-soft); }
.st.on .st-line { stroke: var(--k-dyn); stroke-width: 2.6; }
.st.on .st-lb { stroke: var(--k-dyn); fill: var(--k-dyn-soft); }
.sc-mk { fill: var(--edge); } .sc-mk-on { fill: var(--fg); }
#scinfo section { display: flex; flex-direction: column; gap: 8px; padding-block: 12px; border-bottom: 1px solid var(--line); }
#scinfo section:last-child { border-bottom: 0; }
#scinfo h3 { margin: 0; font-size: 13.5px; font-weight: 600; font-family: var(--f-mono); overflow-wrap: anywhere; }
#scinfo h3.sh { display: flex; justify-content: space-between; font-size: 11px; color: var(--muted); letter-spacing: .05em; }
.sc-hint { padding-top: 10px; }
.sc-act { font: 600 12px var(--f-mono); color: var(--k-dyn); margin-right: 8px; }
.sc-table { display: grid; grid-template-columns: max-content max-content minmax(0, 1fr); gap: 6px 12px; align-items: baseline; }
.sc-row { display: contents; }
.sc-n { font-family: var(--f-mono); font-size: 11px; color: var(--muted); white-space: nowrap; font-variant-numeric: tabular-nums; }
.sc-fns { display: flex; flex-wrap: wrap; gap: 4px 6px; }
.sc-fn { font: 500 11.5px var(--f-mono); padding: 1px 7px; border: 1px solid var(--line); background: var(--panel); overflow-wrap: anywhere; text-align: left; }
.sc-fn:hover { background: var(--inv-bg); color: var(--inv-fg); border-color: var(--inv-bg); }
.sc-fn.off { border-color: var(--d-mod); background: var(--d-mod-soft); }
.sc-fn.lib { border-style: dashed; }
.sc-fn.lib small { color: var(--muted); }
.sc-lib { margin: 0; font-size: 12px; color: var(--muted); }
.sc-fn small, .sc-bugtag { flex: none; margin-left: 6px; font: 600 10px var(--f-mono); color: var(--d-mod); }
.sc-bugtag { color: var(--d-del); }
.sc-fn.missing { color: var(--faint); text-decoration: line-through; }
.sc-test { font: 500 11.5px var(--f-mono); padding: 1px 7px; border: 1px solid var(--line); overflow-wrap: anywhere; }
.sc-warn { margin: 0; font-size: 12px; color: var(--d-mod); }
.sc-list { display: grid; gap: 2px; }
.sc-list button .sc-act, .sc-bugs button .sc-act { flex: none; }
.sc-list button, .sc-bugs button { display: flex; align-items: baseline; gap: 2px; text-align: left; padding: 3px 4px; font: 500 12px var(--f-mono); overflow-wrap: anywhere; }
.sc-list button:hover, .sc-bugs button:hover { background: var(--sunk); }
.sc-bugs { margin: 0; padding-left: 22px; display: grid; gap: 2px; font-size: 12px; color: var(--muted); }
.sc-go { align-self: flex-start; font-family: var(--f-mono); font-size: 11.5px; padding: 4px 10px; border: 1px solid var(--line-strong); background: var(--panel); }
.sc-go:hover { background: var(--inv-bg); color: var(--inv-fg); border-color: var(--inv-bg); }
.gn.sc-impl .box { stroke: var(--k-dyn); stroke-width: 3; }
.gn.sc-bug .box { fill: var(--d-del-soft); }
.gn.sc-bug:not(.sc-impl) .box { stroke: var(--d-del); stroke-width: 2.4; }
.gn.sc-impl.dim, .gn.sc-bug.dim { opacity: .85; }
#sc-lg button { font-family: var(--f-mono); font-size: 11px; color: var(--fg); text-decoration: underline; margin-left: 4px; }
`;
  function refreshChartLegend(sc) {
    const lgSel = document.getElementById("sc-lg-sel");
    if (lgSel) lgSel.textContent = tr("선택한 전이", "Selected transition");
    const lgBug = document.getElementById("sc-lg-bug");
    if (lgBug && sc.bug) lgBug.textContent = isEn() ? "Bug trace" + (sc.bug.invariant ? " (" + sc.bug.invariant + " violated)" : "") : "버그 경로" + (sc.bug.invariant ? " (" + sc.bug.invariant + " 위반)" : "");
    const lgTxt = document.getElementById("sc-lg-txt"), lgClr = document.getElementById("sc-lg-clr");
    if (lgTxt) lgTxt.textContent = tr("상태 차트 전이의 구현 함수", "State chart transition impl");
    if (lgClr) lgClr.textContent = tr("지우기", "Clear");
  }
  function refreshChartI18n() {
    const sc = chart();
    if (!sc) return;
    const tab = document.getElementById("vt-chart");
    if (tab) tab.textContent = tr("상태 차트", "State Chart");
    const bugLb = document.getElementById("sc-bug-lb");
    if (bugLb) bugLb.textContent = tr("버그 경로 강조", "Highlight bug trace");
    refreshChartLegend(sc);
    const meta = document.getElementById("sc-meta");
    if (meta) meta.textContent = isEn() ? sc.name + " · " + sc.states.length + " states · " + sc.transitions.length + " transitions" : sc.name + " · 상태 " + sc.states.length + " · 전이 " + sc.transitions.length;
    if (!document.getElementById("chartview")?.hidden) drawChart();
  }
  function startChart(v0) {
    const sc = chart();
    if (!sc) return;
    const style2 = document.createElement("style");
    style2.id = "chart-css";
    style2.textContent = CSS;
    document.head.appendChild(style2);
    const tab = document.createElement("button");
    tab.type = "button";
    tab.setAttribute("role", "tab");
    tab.id = "vt-chart";
    tab.setAttribute("aria-selected", "false");
    tab.textContent = tr("상태 차트", "State Chart");
    document.querySelector(".viewtabs").appendChild(tab);
    tab.addEventListener("click", () => setView("chart"));
    const panel = document.createElement("div");
    panel.id = "chartview";
    panel.hidden = true;
    panel.innerHTML = '<div class="toolbar"><label><input type="checkbox" id="sc-bug"' + (sc.bug ? "" : " disabled") + '> <span id="sc-bug-lb"></span></label><span class="legend"><span class="lg"><i style="background:var(--k-dyn)"></i><span id="sc-lg-sel"></span></span>' + (sc.bug ? '<span class="lg"><i style="background:var(--d-del)"></i><span id="sc-lg-bug"></span></span>' : "") + '</span><span class="hnote" id="sc-meta"></span></div><div class="scwrap"><svg id="scsvg" role="img" aria-label="State Chart"></svg></div><div id="scinfo"></div>';
    document.getElementById("graphview").after(panel);
    const lg = document.querySelector("#gleg-pop .legend");
    if (lg) {
      const item = document.createElement("span");
      item.className = "lg";
      item.id = "sc-lg";
      item.hidden = true;
      item.innerHTML = '<i style="background:var(--k-dyn)"></i><span id="sc-lg-txt"></span><button type="button" id="sc-lg-clr"></button>';
      item.querySelector("button").addEventListener("click", () => {
        setSel(null);
        setBugOn(false);
        markMap();
        drawMarks();
      });
      lg.appendChild(item);
    }
    refreshChartI18n();
    render(ChartPanel, document.getElementById("scinfo"));
    const box = document.getElementById("sc-bug");
    box.addEventListener("change", () => {
      setBugOn(box.checked);
      drawMarks();
    });
    const svg = document.getElementById("scsvg");
    const pick = (el) => {
      const t = el && el.closest(".st"), s = el && el.closest(".ss");
      if (t) pickTransition(Number(t.dataset.t));
      else if (s) {
        setSelState(s.dataset.s || null);
        setSel(null);
        drawMarks();
      }
    };
    svg.addEventListener("click", (e) => pick(e.target));
    svg.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        pick(e.target);
      }
    });
    mapHooks.push(markMap);
    viewHooks.push((v) => {
      tab.setAttribute("aria-selected", String(v === "chart"));
      panel.hidden = v !== "chart";
      box.checked = bugOn();
      if (v !== "chart") return;
      document.getElementById("chead").hidden = true;
      try {
        history.replaceState(null, "", "#chart");
      } catch {
      }
      requestAnimationFrame(drawChart);
    });
    if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => {
      LAID = null;
      if (!panel.hidden) drawChart();
    });
    if (v0 === "chart") setView("chart");
  }
  delegateEvents(["click"]);

  // src/app/panels.tsx
  var _tmpl$23 = /* @__PURE__ */ template(`<span>`);
  var _tmpl$24 = /* @__PURE__ */ template(`<svg height=10>`);
  var _tmpl$33 = /* @__PURE__ */ template(`<title>`);
  var _tmpl$43 = /* @__PURE__ */ template(`<svg><rect y=0 height=10></svg>`, false, true, false);
  var _tmpl$53 = /* @__PURE__ */ template(`<p class=empty>`);
  var _tmpl$63 = /* @__PURE__ */ template(`<div class=grp><div class=ghead><span></span><span>`);
  var _tmpl$73 = /* @__PURE__ */ template(`<button type=button class=cmd><span></span><span class=p></span><span class=m> · `);
  var _tmpl$82 = /* @__PURE__ */ template(`<span class=tg> · `);
  var _tmpl$92 = /* @__PURE__ */ template(`<div class=ctitle><h1> · `);
  var _tmpl$02 = /* @__PURE__ */ template(`<div class=ctitle><span></span><h1>`);
  var _tmpl$110 = /* @__PURE__ */ template(`<div class=cdesc>`);
  var _tmpl$102 = /* @__PURE__ */ template(`<div class=cmeta><span> <span class=mono></span></span><span> <span class=mono>`);
  var _tmpl$112 = /* @__PURE__ */ template(`<div class=cmeta><span> <b></b></span><span> <b></b></span><span> <b>`);
  var _tmpl$122 = /* @__PURE__ */ template(`<div class=crates>`);
  var _tmpl$132 = /* @__PURE__ */ template(`<span class=ctg>`);
  var _tmpl$142 = /* @__PURE__ */ template(`<div class=cimpact><b>`);
  var _tmpl$152 = /* @__PURE__ */ template(`<section><h3 class=sh><span></span><span></span></h3><div class=codecap><span>:</span><span></span></div><pre class="code codediff">`);
  var _tmpl$162 = /* @__PURE__ */ template(`<p class=explain>`);
  var _tmpl$172 = /* @__PURE__ */ template(`<h3 class=sh><span></span><span>`);
  var _tmpl$182 = /* @__PURE__ */ template(`<div class=tlist>`);
  var _tmpl$192 = /* @__PURE__ */ template(`<button><span>`);
  var _tmpl$202 = /* @__PURE__ */ template(`<section><h2></h2><span class=loc>:</span><div></div><p>`);
  var _tmpl$212 = /* @__PURE__ */ template(`<section><details class=fold><summary><span></span><span></span></summary><div class=links></div></details><details class=fold><summary><span></span><span></span></summary><div class=links>`);
  var _tmpl$223 = /* @__PURE__ */ template(`<section><h3 class=sh><span>`);
  var _tmpl$232 = /* @__PURE__ */ template(`<p class=libt><span class=mono>`);
  var _tmpl$242 = /* @__PURE__ */ template(`<p class=note>`);
  var _tmpl$25 = /* @__PURE__ */ template(`<section><h3 class=sh><span></span><span></span></h3><p class=explain>`);
  var _tmpl$26 = /* @__PURE__ */ template(`<div class=kin>`);
  var _tmpl$27 = /* @__PURE__ */ template(`<button type=button><span class=c><span></span><span></span></span><span class=chon><small>`);
  var _tmpl$28 = /* @__PURE__ */ template(`<small class=tg> · `);
  var _tmpl$29 = /* @__PURE__ */ template(`<span class="dir i">`);
  var _tmpl$30 = /* @__PURE__ */ template(`<span class="dir d">`);
  var _tmpl$31 = /* @__PURE__ */ template(`<details class=unreach><summary></summary><p>`);
  var _tmpl$322 = /* @__PURE__ */ template(`<div class=trail>`);
  var _tmpl$332 = /* @__PURE__ */ template(`<button type=button>`);
  var _tmpl$34 = /* @__PURE__ */ template(`<span class=empty>`);
  var _tmpl$35 = /* @__PURE__ */ template(`<p class="empty libn"> `);
  var _tmpl$36 = /* @__PURE__ */ template(`<p class=empty> `);
  var _tmpl$37 = /* @__PURE__ */ template(`<button class=linkish>`);
  var _tmpl$38 = /* @__PURE__ */ template(`<header><span></span><button type=button id=rclose>`);
  var _tmpl$39 = /* @__PURE__ */ template(`<p class=explain style="padding:8px 6px 2px">`);
  var _tmpl$40 = /* @__PURE__ */ template(`<button type=button class=res><span class=n></span><span class=s></span><span class=w>`);
  var _tmpl$41 = /* @__PURE__ */ template(`<li><button type=button><span class=dot></span><span class=tb><span class=l1><span class=sha></span></span><span class=t>`);
  var _tmpl$422 = /* @__PURE__ */ template(`<span class="vchip v-base">`);
  var _tmpl$432 = /* @__PURE__ */ template(`<span class=role>`);
  var _tmpl$44 = /* @__PURE__ */ template(`<div class=ihead><h2></h2><span class=range>`);
  var _tmpl$45 = /* @__PURE__ */ template(`<div><div class=vtop><h3><span class=vpill></span></h3><p></p></div><div class=vstats><div class=vcell><span></span><b></b><small>+<!> ~<!> −</small></div><div class=vcell><span></span><b>+<!> −</b><small></small></div><div class=vcell><span></span><b> / </b><small></small></div><div class=vcell><span></span><b> / </b><small>`);
  var _tmpl$46 = /* @__PURE__ */ template(`<p class=iempty>`);
  var _tmpl$47 = /* @__PURE__ */ template(`<section class=isec><h3>`);
  var _tmpl$48 = /* @__PURE__ */ template(`<div class=irow><span class=c><span></span><span></span></span><span class=chon><small></small></span><div class=why><span></span><div class=ipath></div><span class=ifoot>`);
  var _tmpl$49 = /* @__PURE__ */ template(`<section class=isec><h3></h3><div class=cmdline><pre id=ncmd></pre><button type=button id=ncopy>`);
  var _tmpl$50 = /* @__PURE__ */ template(`<section class=isec><h3></h3><ul class=rules>`);
  var _tmpl$51 = /* @__PURE__ */ template(`<section class=isec><h3></h3><div class=flist>`);
  var _tmpl$522 = /* @__PURE__ */ template(`<p class=ifoot>`);
  var _tmpl$532 = /* @__PURE__ */ template(`<div class=twrap><table class=ttable><thead><tr><th></th><th></th><th></th></tr></thead><tbody>`);
  var _tmpl$54 = /* @__PURE__ */ template(`<tr><td class=n></td><td class=k></td><td>`);
  var _tmpl$55 = /* @__PURE__ */ template(`<details class=unreach><summary></summary><p class=mono>`);
  var _tmpl$56 = /* @__PURE__ */ template(`<li><span class=st></span><b></b><span class=dt>`);
  var _tmpl$57 = /* @__PURE__ */ template(`<span class=f><span class=p></span><span class=pa>+</span><span class=pd>−`);
  var _tmpl$58 = /* @__PURE__ */ template(`<span class="mono hnote">`);
  var _tmpl$59 = /* @__PURE__ */ template(`<div class=fnchips>`);
  var _tmpl$60 = /* @__PURE__ */ template(`<button type=button><span>`);
  function ImpactBadge(p) {
    return memo(() => {
      const x = impactOf(p.c.id);
      if (!x) return null;
      const [n, u] = hopLabel(x.d);
      return (() => {
        var _el$ = _tmpl$23();
        insert(_el$, (() => {
          var _c$ = memo(() => x.kind === "new");
          return () => _c$() ? tr("새 커맨드", "New cmd") : tr("영향 ", "Impact ") + n + u + " · " + kindLabel(x.kind);
        })());
        createRenderEffect(() => className(_el$, "ib k-" + x.kind));
        return _el$;
      })();
    });
  }
  var SHARED = /* @__PURE__ */ new WeakMap();
  function cmdTarget(S, c) {
    if (!cFamily()) return "";
    let shared = SHARED.get(S);
    if (!shared) {
      const seen = /* @__PURE__ */ new Set();
      shared = /* @__PURE__ */ new Set();
      for (const o of S.CMDS) {
        const k = o.verb + " " + o.label;
        if (seen.has(k)) shared.add(k);
        else seen.add(k);
      }
      SHARED.set(S, shared);
    }
    if (!shared.has(c.verb + " " + c.label)) return "";
    const f = S.F[c.root];
    return f ? ctx().CR[f.cr] || f.cr : "";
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
  function Barcode(p) {
    const filled = Math.max(1, Math.min(p.bars, Math.round(p.ratio * p.bars)));
    const step = p.w / p.bars, bw = Math.max(1, +(step * 0.52).toFixed(2));
    return (() => {
      var _el$2 = _tmpl$24();
      insert(_el$2, (() => {
        var _c$2 = memo(() => !!p.title);
        return () => _c$2() ? (() => {
          var _el$3 = _tmpl$33();
          insert(_el$3, () => p.title);
          return _el$3;
        })() : null;
      })(), null);
      insert(_el$2, () => Array.from({
        length: p.bars
      }, (_, i) => (() => {
        var _el$4 = _tmpl$43();
        setAttribute(_el$4, "width", bw);
        setAttribute(_el$4, "class", i < filled ? "fg" : "bg");
        createRenderEffect(() => setAttribute(_el$4, "x", +(i * step).toFixed(2)));
        return _el$4;
      })()), null);
      createRenderEffect((_p$) => {
        var _v$ = p.cls, _v$2 = p.w, _v$3 = "0 0 " + p.w + " 10", _v$4 = p.title ? void 0 : "true";
        _v$ !== _p$.e && setAttribute(_el$2, "class", _p$.e = _v$);
        _v$2 !== _p$.t && setAttribute(_el$2, "width", _p$.t = _v$2);
        _v$3 !== _p$.a && setAttribute(_el$2, "viewBox", _p$.a = _v$3);
        _v$4 !== _p$.o && setAttribute(_el$2, "aria-hidden", _p$.o = _v$4);
        return _p$;
      }, {
        e: void 0,
        t: void 0,
        a: void 0,
        o: void 0
      });
      return _el$2;
    })();
  }
  function Catalog() {
    return memo(() => {
      const S = snap(), list = catalogGroups(S, filter());
      if (!S.CMDS.length) return (() => {
        var _el$5 = _tmpl$53();
        insert(_el$5, () => tr("외부 커맨드가 없습니다.", "No external commands."));
        return _el$5;
      })();
      if (!list.length) return (() => {
        var _el$6 = _tmpl$53();
        insert(_el$6, () => tr("맞는 커맨드가 없습니다.", "No matching commands."));
        return _el$6;
      })();
      const order = list.flatMap(([, cs]) => cs), place = new Map(order.map((c, i) => [c, i]));
      const shown = progressive(order.length, CATALOG_FIRST, CATALOG_STEP, true), drawn = (c) => place.get(c) < shown();
      const stats = createMemo(() => ENG.cmdStats(S, order.slice(0, shown()).map((c) => c.id)));
      const maxN = createMemo(() => {
        let m = 1;
        for (const v of stats().values()) if (v.n > m) m = v.n;
        return m;
      });
      return createComponent(For, {
        get each() {
          return list.filter(([, cs]) => drawn(cs[0]));
        },
        children: ([g, cs]) => (() => {
          var _el$7 = _tmpl$63(), _el$8 = _el$7.firstChild, _el$9 = _el$8.firstChild, _el$0 = _el$9.nextSibling;
          insert(_el$9, g);
          insert(_el$0, () => cs.length);
          insert(_el$7, createComponent(For, {
            get each() {
              return cs.filter(drawn);
            },
            children: (c) => {
              const s = stats().get(c.id);
              return (() => {
                var _el$1 = _tmpl$73(), _el$10 = _el$1.firstChild, _el$11 = _el$10.nextSibling, _el$12 = _el$11.nextSibling, _el$13 = _el$12.firstChild;
                _el$1.$$click = () => selectCmd(c.id);
                insert(_el$10, () => c.verb);
                insert(_el$11, () => c.label, null);
                insert(_el$11, () => ((t) => t ? (() => {
                  var _el$14 = _tmpl$82(), _el$15 = _el$14.firstChild;
                  insert(_el$14, t, null);
                  return _el$14;
                })() : null)(cmdTarget(S, c)), null);
                insert(_el$1, createComponent(Barcode, {
                  cls: "cmeter",
                  get ratio() {
                    return s.n / maxN();
                  },
                  bars: 8,
                  w: 28
                }), _el$12);
                insert(_el$12, () => c.desc, _el$13);
                insert(_el$12, () => {
                  const [fn, fu] = hopLabel(s.far);
                  return isEn() ? s.n + " fns · max " + fn + fu : "함수 " + s.n + " · 최대 " + fn + fu;
                }, null);
                insert(_el$1, createComponent(ImpactBadge, {
                  c
                }), null);
                createRenderEffect((_p$) => {
                  var _v$5 = c.id, _v$6 = c.id === cur() ? "true" : "false", _v$7 = "verb " + c.verb;
                  _v$5 !== _p$.e && setAttribute(_el$1, "data-cmd", _p$.e = _v$5);
                  _v$6 !== _p$.t && setAttribute(_el$1, "aria-current", _p$.t = _v$6);
                  _v$7 !== _p$.a && className(_el$10, _p$.a = _v$7);
                  return _p$;
                }, {
                  e: void 0,
                  t: void 0,
                  a: void 0
                });
                return _el$1;
              })();
            }
          }), null);
          return _el$7;
        })()
      });
    });
  }
  function Head() {
    return memo(() => {
      const S = snap(), c = S.CMD[cur()];
      if (!c) return (() => {
        var _el$16 = _tmpl$92(), _el$17 = _el$16.firstChild, _el$18 = _el$17.firstChild;
        insert(_el$17, () => ctx().DATA.repo.name, _el$18);
        insert(_el$17, () => tr("전체 저장소", "Repository"), null);
        return _el$16;
      })();
      const sm = ENG.summary(S, c.id), byCrate = Object.fromEntries(sm.crates), bounds = sm.bounds;
      const reached = ENG.cmdStats(S, [c.id]).get(c.id);
      const x = impactOf(c.id);
      return [(() => {
        var _el$19 = _tmpl$02(), _el$20 = _el$19.firstChild, _el$21 = _el$20.nextSibling;
        insert(_el$20, () => c.verb);
        insert(_el$21, () => c.label);
        insert(_el$19, () => ((t) => t ? (() => {
          var _el$41 = _tmpl$132();
          insert(_el$41, t);
          return _el$41;
        })() : null)(cmdTarget(S, c)), null);
        createRenderEffect(() => className(_el$20, "verb " + c.verb));
        return _el$19;
      })(), (() => {
        var _el$22 = _tmpl$110();
        insert(_el$22, () => c.desc);
        return _el$22;
      })(), memo(() => x ? (() => {
        const [n, u] = hopLabel(x.d);
        return (() => {
          var _el$42 = _tmpl$142(), _el$43 = _el$42.firstChild;
          insert(_el$42, () => tr("영향: ", "Impact: "), _el$43);
          insert(_el$43, (() => {
            var _c$3 = memo(() => x.kind === "new");
            return () => _c$3() ? tr("새 커맨드", "New cmd") : n + u + " " + kindLabel(x.kind);
          })());
          insert(_el$42, (() => {
            var _c$4 = memo(() => x.kind === "new");
            return () => _c$4() ? "" : ", " + S.F[x.via].name;
          })(), null);
          return _el$42;
        })();
      })() : null), (() => {
        var _el$23 = _tmpl$102(), _el$24 = _el$23.firstChild, _el$25 = _el$24.firstChild, _el$26 = _el$25.nextSibling, _el$27 = _el$24.nextSibling, _el$28 = _el$27.firstChild, _el$29 = _el$28.nextSibling;
        insert(_el$24, () => tr("등록 위치", "Registered"), _el$25);
        insert(_el$26, () => c.reg);
        insert(_el$27, () => tr("핸들러", "Handler"), _el$28);
        insert(_el$29, () => S.F[c.root].name);
        return _el$23;
      })(), (() => {
        var _el$30 = _tmpl$112(), _el$31 = _el$30.firstChild, _el$32 = _el$31.firstChild, _el$33 = _el$32.nextSibling, _el$34 = _el$31.nextSibling, _el$35 = _el$34.firstChild, _el$36 = _el$35.nextSibling, _el$37 = _el$34.nextSibling, _el$38 = _el$37.firstChild, _el$39 = _el$38.nextSibling;
        insert(_el$31, () => tr("도달하는 함수", "Reachable fns"), _el$32);
        insert(_el$33, () => reached.n);
        insert(_el$31, () => tr("개", ""), null);
        insert(_el$34, () => tr("거치는 " + unit(), "Traversed " + unit() + "s"), _el$35);
        insert(_el$36, () => Object.keys(byCrate).length);
        insert(_el$34, () => tr("개", ""), null);
        insert(_el$37, () => tr("비동기·네트워크 경계", "Async / net bounds"), _el$38);
        insert(_el$39, bounds);
        insert(_el$37, () => tr("곳", ""), null);
        return _el$30;
      })(), (() => {
        var _el$40 = _tmpl$122();
        insert(_el$40, () => Object.entries(byCrate).sort((a, b) => b[1] - a[1]).map(([cr, n]) => createComponent(CrateChip, {
          cr,
          n
        })));
        return _el$40;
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
      var _el$44 = _tmpl$152(), _el$45 = _el$44.firstChild, _el$46 = _el$45.firstChild, _el$47 = _el$46.nextSibling, _el$48 = _el$45.nextSibling, _el$49 = _el$48.firstChild, _el$50 = _el$49.firstChild, _el$51 = _el$49.nextSibling, _el$52 = _el$48.nextSibling;
      insert(_el$46, () => tr("이번 비교에서 바뀐 코드", "Changed in this diff"));
      insert(_el$47, () => dlabel(f.d));
      insert(_el$44, by ? (() => {
        var _el$53 = _tmpl$162();
        insert(_el$53, by);
        return _el$53;
      })() : null, _el$48);
      insert(_el$49, () => f.file, _el$50);
      insert(_el$49, () => f.line, null);
      insert(_el$51, (() => {
        var _c$5 = memo(() => f.d === "mod");
        return () => _c$5() ? "+" + ops.filter((o) => o[0] === "+").length + " −" + ops.filter((o) => o[0] === "-").length : dlabel(f.d);
      })());
      _el$52.innerHTML = lines;
      insert(_el$44, (() => {
        var _c$6 = memo(() => !!tests.length);
        return () => _c$6() ? [(() => {
          var _el$54 = _tmpl$172(), _el$55 = _el$54.firstChild, _el$56 = _el$55.nextSibling;
          insert(_el$55, () => tr("이 함수에 닿는 테스트", "Tests reaching this function"));
          insert(_el$56, () => tests.length);
          return _el$54;
        })(), (() => {
          var _el$57 = _tmpl$182();
          insert(_el$57, () => tests.map((t) => (() => {
            var _el$58 = _tmpl$23();
            insert(_el$58, () => t.name);
            return _el$58;
          })()));
          return _el$57;
        })()] : null;
      })(), null);
      createRenderEffect(() => className(_el$47, "dchip d-" + f.d));
      return _el$44;
    })();
  }
  var KIN_FIRST = 40;
  var KIN_STEP = 100;
  function Inspector() {
    return memo(() => {
      const id = inspected();
      if (!id) return null;
      const S = snap(), F = S.F, f = F[id], kin = kinship(id), reach = new Set(kin.map((k) => k.c.id));
      const un = S.CMDS.filter((c) => !reach.has(c.id)), c0 = S.CMD[cur()], p = c0 && pathTo(c0.id, id);
      const callers = callersOf(id), callees = S.E[id] || [], isHandler = S.CMDS.some((c) => c.root === id);
      const kinShown = progressive(kin.length, KIN_FIRST, KIN_STEP, true);
      const link = (x, e) => (() => {
        var _el$59 = _tmpl$192(), _el$60 = _el$59.firstChild;
        _el$59.$$click = () => inspectLink(x);
        setAttribute(_el$59, "data-inspect", x);
        insert(_el$59, createComponent(EkTag, {
          e
        }), _el$60);
        insert(_el$60, createComponent(FnName, {
          get n() {
            return F[x].name;
          }
        }));
        return _el$59;
      })();
      return [(() => {
        var _el$61 = _tmpl$202(), _el$62 = _el$61.firstChild, _el$63 = _el$62.nextSibling, _el$64 = _el$63.firstChild, _el$65 = _el$63.nextSibling, _el$66 = _el$65.nextSibling;
        insert(_el$62, createComponent(FnName, {
          get n() {
            return f.name;
          }
        }));
        insert(_el$63, () => f.file, _el$64);
        insert(_el$63, () => f.line, null);
        insert(_el$63, createComponent(FileBadge, {
          get path() {
            return f.file;
          }
        }), null);
        insert(_el$65, createComponent(CrateChip, {
          get cr() {
            return f.cr;
          }
        }));
        insert(_el$61, (() => {
          var _c$7 = memo(() => !!f.lt);
          return () => _c$7() ? (() => {
            var _el$81 = _tmpl$232(), _el$82 = _el$81.firstChild;
            insert(_el$81, () => tr("라이브러리가 부르는 구현: ", "Library-called impl: "), _el$82);
            insert(_el$82, () => f.lt);
            return _el$81;
          })() : null;
        })(), _el$66);
        insert(_el$66, () => f.sum);
        insert(_el$61, (() => {
          var _c$8 = memo(() => !!docRest(f));
          return () => _c$8() ? (() => {
            var _el$83 = _tmpl$162();
            insert(_el$83, () => docRest(f));
            return _el$83;
          })() : null;
        })(), null);
        insert(_el$61, (() => {
          var _c$9 = memo(() => !!f.note);
          return () => _c$9() ? (() => {
            var _el$84 = _tmpl$242();
            insert(_el$84, () => f.note);
            return _el$84;
          })() : null;
        })(), null);
        return _el$61;
      })(), createComponent(DiffSection, {
        f
      }), createComponent(ChartSection, {
        id
      }), c0 && [(() => {
        var _el$85 = _tmpl$25(), _el$86 = _el$85.firstChild, _el$87 = _el$86.firstChild, _el$88 = _el$87.nextSibling, _el$89 = _el$86.nextSibling;
        insert(_el$87, () => tr("커맨드와의 촌수", "Command Distance"));
        insert(_el$88, () => kin.length);
        insert(_el$85, (() => {
          var _c$10 = memo(() => !!kin.length);
          return () => _c$10() ? (() => {
            var _el$93 = _tmpl$26();
            insert(_el$93, createComponent(For, {
              get each() {
                return kin.slice(0, kinShown());
              },
              children: (k) => (() => {
                var _el$94 = _tmpl$27(), _el$95 = _el$94.firstChild, _el$96 = _el$95.firstChild, _el$97 = _el$96.nextSibling, _el$98 = _el$95.nextSibling, _el$99 = _el$98.firstChild;
                _el$94.$$click = () => {
                  reveal(k.c.id, id, true);
                  focusIfGraph();
                };
                insert(_el$96, () => k.c.verb);
                insert(_el$97, () => k.c.label, null);
                insert(_el$97, () => ((t) => t ? (() => {
                  var _el$100 = _tmpl$28(), _el$101 = _el$100.firstChild;
                  insert(_el$100, t, null);
                  return _el$100;
                })() : null)(cmdTarget(S, k.c)), null);
                insert(_el$98, () => hopLabel(k.d)[0], _el$99);
                insert(_el$99, () => hopLabel(k.d)[1]);
                insert(_el$94, (() => {
                  var _c$12 = memo(() => !!k.ind);
                  return () => _c$12() ? (() => {
                    var _el$102 = _tmpl$29();
                    insert(_el$102, () => tr("간접 · ", "Indirect · "), null);
                    insert(_el$102, () => k.via.join(", "), null);
                    return _el$102;
                  })() : (() => {
                    var _el$103 = _tmpl$30();
                    insert(_el$103, () => tr("직접", "Direct"));
                    return _el$103;
                  })();
                })(), null);
                createRenderEffect((_p$) => {
                  var _v$0 = k.c.id, _v$1 = "verb " + k.c.verb;
                  _v$0 !== _p$.e && setAttribute(_el$94, "data-reveal", _p$.e = _v$0);
                  _v$1 !== _p$.t && className(_el$96, _p$.t = _v$1);
                  return _p$;
                }, {
                  e: void 0,
                  t: void 0
                });
                return _el$94;
              })()
            }));
            return _el$93;
          })() : createComponent(NoKin, {
            id
          });
        })(), _el$89);
        insert(_el$89, () => tr("촌수는 커맨드 핸들러를 1촌으로 두고 가장 짧은 호출 경로의 단계 수입니다. 간접은 채널, 별도 태스크, 네트워크를 한 번 이상 건넌다는 뜻입니다.", "Hops measure the shortest call chain from a command handler (1 hop). Indirect crosses a channel, spawned task, or network boundary."));
        insert(_el$85, (() => {
          var _c$11 = memo(() => !!un.length);
          return () => _c$11() ? (() => {
            var _el$104 = _tmpl$31(), _el$105 = _el$104.firstChild, _el$106 = _el$105.nextSibling;
            insert(_el$105, (() => {
              var _c$13 = memo(() => !!isEn());
              return () => _c$13() ? un.length + " unreachable commands" : "호출 경로가 없는 커맨드 " + un.length + "개";
            })());
            insert(_el$106, () => un.map((c) => c.verb + " " + c.label).join(", "));
            return _el$104;
          })() : null;
        })(), null);
        return _el$85;
      })(), (() => {
        var _el$90 = _tmpl$223(), _el$91 = _el$90.firstChild, _el$92 = _el$91.firstChild;
        insert(_el$92, () => c0.verb + " " + c0.label + tr(" 경로", " path"));
        insert(_el$90, p ? (() => {
          var _el$107 = _tmpl$322();
          insert(_el$107, () => p.map((s, i) => {
            const ind = !!(s.e && ENG.INDIRECT.has(s.e.k));
            return [i ? (() => {
              var _el$109 = _tmpl$23();
              className(_el$109, "arr" + (ind ? " ind" : ""));
              insert(_el$109, (() => {
                var _c$14 = memo(() => !!(ind && s.e));
                return () => _c$14() ? s.e.via || "⇢" : "→";
              })());
              return _el$109;
            })() : null, (() => {
              var _el$108 = _tmpl$332();
              _el$108.$$click = () => {
                reveal(cur(), s.id, true);
                focusIfGraph();
              };
              insert(_el$108, createComponent(FnName, {
                get n() {
                  return F[s.id].name;
                }
              }));
              createRenderEffect(() => setAttribute(_el$108, "data-go", s.id));
              return _el$108;
            })()];
          }));
          return _el$107;
        })() : (() => {
          var _el$110 = _tmpl$53();
          insert(_el$110, () => tr("현재 커맨드에서는 이 함수에 닿지 않습니다.", "Unreachable from the current command."));
          return _el$110;
        })(), null);
        return _el$90;
      })()], (() => {
        var _el$67 = _tmpl$212(), _el$68 = _el$67.firstChild, _el$69 = _el$68.firstChild, _el$70 = _el$69.firstChild, _el$71 = _el$70.nextSibling, _el$72 = _el$69.nextSibling, _el$73 = _el$68.nextSibling, _el$74 = _el$73.firstChild, _el$75 = _el$74.firstChild, _el$76 = _el$75.nextSibling, _el$77 = _el$74.nextSibling;
        insert(_el$70, () => tr("호출하는 곳", "Callers"));
        insert(_el$71, () => callers.length);
        insert(_el$72, (() => {
          var _c$0 = memo(() => !!callers.length);
          return () => _c$0() ? callers.map((c) => link(c.id, c.e)) : (() => {
            var _el$111 = _tmpl$34();
            insert(_el$111, (() => {
              var _c$15 = memo(() => !!f.lt);
              return () => _c$15() ? tr("없음. 라이브러리 코드가 부릅니다.", "None. Called by external library code.") : isHandler ? tr("없음. 외부 커맨드의 핸들러입니다.", "None. Entry handler for an external command.") : tr("없음. 공개 그래프 안에 호출자가 없습니다.", "None in the public call graph.");
            })());
            return _el$111;
          })();
        })());
        insert(_el$75, () => tr("호출하는 대상", "Callees"));
        insert(_el$76, () => callees.length);
        insert(_el$77, (() => {
          var _c$1 = memo(() => !!callees.length);
          return () => _c$1() ? callees.map((e) => link(e.to, e)) : (() => {
            var _el$112 = _tmpl$34();
            insert(_el$112, () => tr("없음", "None"));
            return _el$112;
          })();
        })());
        createRenderEffect((_p$) => {
          var _v$8 = callers.length <= 12, _v$9 = callees.length <= 12;
          _v$8 !== _p$.e && (_el$68.open = _p$.e = _v$8);
          _v$9 !== _p$.t && (_el$73.open = _p$.t = _v$9);
          return _p$;
        }, {
          e: void 0,
          t: void 0
        });
        return _el$67;
      })(), (() => {
        var _el$78 = _tmpl$223(), _el$79 = _el$78.firstChild, _el$80 = _el$79.firstChild;
        insert(_el$80, () => tr("소스 코드", "Source"));
        insert(_el$78, createComponent(CodeBlock, {
          f
        }), null);
        return _el$78;
      })()];
    });
  }
  var LIB_SHOWN = 3;
  function NoKin(p) {
    const S = snap(), r = ENG.reached(S, p.id), none2 = tr("어느 외부 커맨드에서도 호출 경로가 없습니다.", "Unreachable from any external command.");
    if (r === "library") return (() => {
      var _el$113 = _tmpl$35(), _el$114 = _el$113.firstChild;
      insert(_el$113, none2, _el$114);
      insert(_el$113, () => tr("저장소 밖 trait의 구현이라 라이브러리 코드가 부릅니다.", "Implements an external trait called by library code."), null);
      return _el$113;
    })();
    if (r !== "underLibrary") return (() => {
      var _el$115 = _tmpl$36(), _el$116 = _el$115.firstChild;
      insert(_el$115, none2, _el$116);
      insert(_el$115, () => tr("테스트나 예제에서만 쓸 수 있습니다.", "May be used only in tests or examples."), null);
      return _el$115;
    })();
    const lc = ENG.libraryCallers(S, p.id, LIB_SHOWN);
    return (() => {
      var _el$117 = _tmpl$35(), _el$118 = _el$117.firstChild;
      insert(_el$117, none2, _el$118);
      insert(_el$117, () => tr("라이브러리가 부르는 구현에서 닿습니다: ", "Reached via library-called impl: "), null);
      insert(_el$117, () => lc.ids.map((x, i) => [i ? ", " : "", (() => {
        var _el$119 = _tmpl$37();
        _el$119.$$click = () => inspectLink(x);
        setAttribute(_el$119, "data-inspect", x);
        insert(_el$119, () => S.F[x].name);
        return _el$119;
      })()]), null);
      insert(_el$117, (() => {
        var _c$16 = memo(() => lc.total > lc.ids.length);
        return () => _c$16() ? memo(() => !!isEn())() ? " +" + (lc.total - lc.ids.length) + " more" : " 외 " + (lc.total - lc.ids.length) + "개" : "";
      })(), null);
      return _el$117;
    })();
  }
  function unreachedNote(id) {
    const S = snap(), r = ENG.reached(S, id);
    if (r === "library") {
      const t = S.F[id].lt;
      return tr("라이브러리가 부르는 구현 · ", "Library-called impl · ") + t.slice(t.lastIndexOf("::") + 2);
    }
    return r === "underLibrary" ? tr("라이브러리가 부르는 구현에서 닿음", "Reached via library-called impl") : tr("외부 커맨드와 연결 없음", "No path from external commands");
  }
  var docRest = (f) => f.doc.startsWith(f.sum) ? f.doc.slice(f.sum.length).trim() : f.doc;
  function Results() {
    return memo(() => {
      const r = results();
      if (!r) return null;
      const top = r.rows.length ? r.rows[0].s : 1;
      return [(() => {
        var _el$120 = _tmpl$38(), _el$121 = _el$120.firstChild, _el$122 = _el$121.nextSibling;
        insert(_el$121, (() => {
          var _c$17 = memo(() => !!isEn());
          return () => _c$17() ? r.rows.length + ' results for "' + r.q + '"' : '"' + r.q + '" 결과 ' + r.rows.length + "개";
        })());
        _el$122.$$click = () => setResultsOpen(false);
        insert(_el$122, () => tr("닫기", "Close"));
        return _el$120;
      })(), memo(() => memo(() => !!r.rows.length)() ? r.rows.map(({
        f,
        s,
        n
      }) => {
        const [dn, du] = n ? hopLabel(n.d) : ["", ""];
        return (() => {
          var _el$124 = _tmpl$40(), _el$125 = _el$124.firstChild, _el$126 = _el$125.nextSibling, _el$127 = _el$126.nextSibling;
          _el$124.$$click = () => revealFromSearch(f.id);
          insert(_el$125, createComponent(FnName, {
            get n() {
              return f.name;
            }
          }));
          insert(_el$124, createComponent(Barcode, {
            cls: "bar",
            ratio: s / top,
            bars: 16,
            w: 64,
            get title() {
              return tr("관련도", "Relevance");
            }
          }), _el$126);
          insert(_el$126, () => f.sum || f.doc);
          insert(_el$127, () => n ? tr("가장 가까운 커맨드 ", "Nearest command ") + n.c.verb + " " + n.c.label + " · " + dn + du + (n.ind ? tr(" · 간접", " · indirect") : "") : unreachedNote(f.id));
          createRenderEffect(() => setAttribute(_el$124, "data-hit", f.id));
          return _el$124;
        })();
      }) : (() => {
        var _el$128 = _tmpl$53();
        insert(_el$128, () => tr("맞는 코드를 찾지 못했습니다. 다른 말로 물어보세요.", "No matching code found. Try different keywords."));
        return _el$128;
      })()), (() => {
        var _el$123 = _tmpl$39();
        insert(_el$123, () => tr("함수 이름, 모듈과 파일 경로(snake_case와 CamelCase 경계로 나눔), 요약, 문서 주석, 키워드를 BM25로 점수 매깁니다. 한국어는 조사를 하나 떼고 두 글자씩 끊어 맞춥니다. 어느 커맨드에서도 닿지 않는 함수는 낮추고, 상위 후보끼리 호출로 가까우면 올립니다.", "BM25 scoring over symbol names, module/file paths (split on snake_case/CamelCase), summaries, doc comments, and keywords. Unreachable functions rank lower; call-adjacent top candidates boost each other."));
        return _el$123;
      })()];
    });
  }
  function commitRole(i, on, base, head) {
    if (!on) return i === head ? tr("보는 중", "Viewing") : "";
    if (i === base) return tr("기준", "Base");
    return i === head ? tr("비교", "Head") : "";
  }
  function commitClass(i, on, base, head) {
    const inRange = on && i > base && i <= head;
    return "tc" + (on && i === base ? " base" : "") + (i === head ? " head" : "") + (inRange ? " in" : "");
  }
  function Timeline() {
    return memo(() => {
      const {
        COMMITS,
        PER_COMMIT
      } = ctx(), on = diffOn(), B = hb(), Hd = hh();
      return COMMITS.map((c, i) => {
        const role = commitRole(i, on, B, Hd);
        const cls = commitClass(i, on, B, Hd);
        const v = PER_COMMIT[i];
        const seg = on && i >= B && i < Hd;
        return (() => {
          var _el$129 = _tmpl$41(), _el$130 = _el$129.firstChild, _el$131 = _el$130.firstChild, _el$132 = _el$131.nextSibling, _el$133 = _el$132.firstChild, _el$134 = _el$133.firstChild, _el$135 = _el$133.nextSibling;
          className(_el$129, seg ? "inr" : "");
          _el$130.$$click = () => chooseCommit(i);
          className(_el$130, cls);
          setAttribute(_el$130, "data-commit", i);
          setAttribute(_el$130, "aria-pressed", i === Hd ? "true" : "false");
          insert(_el$134, () => c.sha.slice(0, 12));
          insert(_el$133, (() => {
            var _c$18 = memo(() => !!(c.base || !v));
            return () => _c$18() ? (() => {
              var _el$136 = _tmpl$422();
              insert(_el$136, () => tr("릴리스", "Base"));
              return _el$136;
            })() : (() => {
              var _el$137 = _tmpl$23();
              className(_el$137, "vchip v-" + v);
              insert(_el$137, () => verdictInfo(v)[0]);
              return _el$137;
            })();
          })(), null);
          insert(_el$133, role ? (() => {
            var _el$138 = _tmpl$432();
            insert(_el$138, role);
            return _el$138;
          })() : null, null);
          insert(_el$135, () => c.title);
          createRenderEffect(() => setAttribute(_el$130, "title", c.sha + (c.pr ? " · PR #" + c.pr : "") + " · " + c.when + " · " + c.title));
          return _el$129;
        })();
      });
    });
  }
  var IMPACT_STEP = {
    rows: [12, 100],
    tests: [100, 400]
  };
  function impactSummary(D, S, total) {
    const {
      COMMITS
    } = ctx();
    const one = D.hi === D.bi + 1, hc = COMMITS[D.hi], bc = COMMITS[D.bi];
    const fnN = D.n.add + D.n.mod + D.n.del;
    const vd = verdictInfo(D.verdict), hit = D.rules.filter((r) => r.hit && r.level !== "info");
    const nCommits = D.hi - D.bi;
    return [(() => {
      var _el$139 = _tmpl$44(), _el$140 = _el$139.firstChild, _el$141 = _el$140.nextSibling;
      insert(_el$140, () => one ? hc.title : isEn() ? nCommits + " commits since " + bc.sha.slice(0, 12) : bc.sha.slice(0, 12) + " 이후 " + nCommits + "개 커밋");
      insert(_el$141, () => (one ? tr("커밋 1개", "1 commit") : isEn() ? nCommits + " commits" : "커밋 " + nCommits + "개") + " · " + bc.sha + ".." + hc.sha + (one && hc.pr ? " · PR #" + hc.pr : "") + " · " + hc.when + tr(" 머지 · 파일 ", " · ") + D.files.length + tr("개", " files"));
      return _el$139;
    })(), (() => {
      var _el$142 = _tmpl$45(), _el$143 = _el$142.firstChild, _el$144 = _el$143.firstChild, _el$145 = _el$144.firstChild, _el$146 = _el$144.nextSibling, _el$147 = _el$143.nextSibling, _el$148 = _el$147.firstChild, _el$149 = _el$148.firstChild, _el$150 = _el$149.nextSibling, _el$151 = _el$150.nextSibling, _el$152 = _el$151.firstChild, _el$155 = _el$152.nextSibling, _el$153 = _el$155.nextSibling, _el$156 = _el$153.nextSibling, _el$154 = _el$156.nextSibling, _el$157 = _el$148.nextSibling, _el$158 = _el$157.firstChild, _el$159 = _el$158.nextSibling, _el$160 = _el$159.firstChild, _el$162 = _el$160.nextSibling, _el$161 = _el$162.nextSibling, _el$163 = _el$159.nextSibling, _el$164 = _el$157.nextSibling, _el$165 = _el$164.firstChild, _el$166 = _el$165.nextSibling, _el$167 = _el$166.firstChild, _el$168 = _el$166.nextSibling, _el$169 = _el$164.nextSibling, _el$170 = _el$169.firstChild, _el$171 = _el$170.nextSibling, _el$172 = _el$171.firstChild, _el$173 = _el$171.nextSibling;
      insert(_el$145, () => tr("PR 테스트 판정", "PR Test Verdict"));
      insert(_el$144, () => vd[0], null);
      insert(_el$146, () => vd[1] + ". " + (hit.length ? tr("걸린 규칙: ", "Triggered rules: ") + hit.map((r) => ruleLabel(r.id)).join(", ") + "." : tr("걸린 규칙이 없습니다.", "No rules triggered.")));
      insert(_el$149, () => tr("바뀐 함수", "Changed fns"));
      insert(_el$150, fnN);
      insert(_el$151, () => D.n.add, _el$155);
      insert(_el$151, () => D.n.mod, _el$156);
      insert(_el$151, () => D.n.del, null);
      insert(_el$158, () => tr("호출 관계", "Call edges"));
      insert(_el$159, () => D.eAdd, _el$162);
      insert(_el$159, () => D.eDel, null);
      insert(_el$163, () => tr("추가 · 삭제 엣지", "Added · Removed"));
      insert(_el$165, () => tr("영향 커맨드", "Impacted cmds"));
      insert(_el$166, () => D.impact.length, _el$167);
      insert(_el$166, () => S.CMDS.length, null);
      insert(_el$168, () => tr("외부 진입점", "External entrypoints"));
      insert(_el$170, () => tr("실행 테스트", "Tests to run"));
      insert(_el$171, (() => {
        var _c$19 = memo(() => D.verdict === "full");
        return () => _c$19() ? total : D.tests.length;
      })(), _el$172);
      insert(_el$171, total, null);
      insert(_el$173, (() => {
        var _c$20 = memo(() => !!(D.verdict === "widen" && D.packageScope.length));
        return () => _c$20() ? "+ " + unit() + tr(" 범위", " scope") : memo(() => D.verdict === "full")() ? tr("전체 실행", "Full suite") : tr("선택 실행", "Targeted");
      })());
      createRenderEffect(() => className(_el$142, "verdict v-" + D.verdict));
      return _el$142;
    })()];
  }
  function ImpactView() {
    return memo(() => {
      const D = diff();
      if (!D) return (() => {
        var _el$174 = _tmpl$46();
        insert(_el$174, () => tr("비교가 꺼져 있습니다. 위쪽 히스토리에서 커밋을 누르거나 비교를 켜면 바뀐 함수, 영향받는 커맨드, 다시 돌릴 테스트가 여기에 나옵니다.", "Diff comparison is off. Open Commit History above and pick a commit or enable Diff to inspect impacted commands and tests."));
        return _el$174;
      })();
      const S = snap(), F = S.F, one = D.hi === D.bi + 1;
      const total = D.tests.length + D.skipped.length;
      const summary = impactSummary(D, S, total);
      const ch = Object.keys(D.st);
      const shownI = progressive(D.impact.length, IMPACT_STEP.rows[0], IMPACT_STEP.rows[1], true);
      return [summary, (() => {
        var _el$175 = _tmpl$47(), _el$176 = _el$175.firstChild;
        insert(_el$176, () => tr("영향받는 외부 커맨드 ", "Impacted External Commands "), null);
        insert(_el$176, () => D.impact.length, null);
        insert(_el$175, (() => {
          var _c$21 = memo(() => !!D.impact.length);
          return () => _c$21() ? null : (() => {
            var _el$177 = _tmpl$46();
            insert(_el$177, (() => {
              var _c$22 = memo(() => !!isEn());
              return () => _c$22() ? "No changed " + langWord() + " functions found in the call graph." + (D.verdict === "full" ? " Falling back to full test suite per policy rules below." : "") : "바뀐 " + langWord() + " 함수가 없어서 호출 그래프로는 영향받는 커맨드를 찾지 못했습니다." + (D.verdict === "full" ? " 그래서 아래 규칙에 따라 전체 테스트를 돌립니다." : "");
            })());
            return _el$177;
          })();
        })(), null);
        insert(_el$175, createComponent(For, {
          get each() {
            return D.impact.slice(0, shownI());
          },
          children: (x) => (() => {
            var _el$178 = _tmpl$48(), _el$179 = _el$178.firstChild, _el$180 = _el$179.firstChild, _el$181 = _el$180.nextSibling, _el$182 = _el$179.nextSibling, _el$183 = _el$182.firstChild, _el$184 = _el$182.nextSibling, _el$185 = _el$184.firstChild, _el$186 = _el$185.nextSibling, _el$187 = _el$186.nextSibling;
            insert(_el$180, () => x.c.verb);
            insert(_el$181, () => x.c.label);
            insert(_el$182, () => hopLabel(x.d)[0], _el$183);
            insert(_el$183, () => hopLabel(x.d)[1]);
            insert(_el$185, () => kindLabel(x.kind));
            insert(_el$186, () => x.ids.map((id, i) => {
              const e = x.edges[i - 1], ind = !!(e && ENG.INDIRECT.has(e.k));
              return [i ? (() => {
                var _el$189 = _tmpl$23();
                className(_el$189, "arr" + (ind ? " ind" : ""));
                insert(_el$189, () => ind ? e.via || "⇢" : "→");
                return _el$189;
              })() : null, (() => {
                var _el$188 = _tmpl$332();
                _el$188.$$click = () => revealImpact(x.c.id, id);
                insert(_el$188, createComponent(FnName, {
                  get n() {
                    return F[id].name;
                  }
                }));
                createRenderEffect((_p$) => {
                  var _v$12 = x.c.id + "|" + id, _v$13 = i === x.ids.length - 1 ? "hitfn" : void 0;
                  _v$12 !== _p$.e && setAttribute(_el$188, "data-ireveal", _p$.e = _v$12);
                  _v$13 !== _p$.t && className(_el$188, _p$.t = _v$13);
                  return _p$;
                }, {
                  e: void 0,
                  t: void 0
                });
                return _el$188;
              })()];
            }));
            insert(_el$187, (() => {
              var _c$23 = memo(() => x.kind === "new");
              return () => _c$23() ? tr("이 비교에서 새로 등록된 커맨드입니다. 등록 위치 ", "Command registered in this diff at ") + x.c.reg : memo(() => x.kind === "data")() ? memo(() => !!isEn())() ? "Calls " + F[x.via].name + ", then connects to changed code via " + (x.group ? x.group.label : "") + " data coupling." : F[x.via].name + "까지는 호출로 닿고, 거기서부터는 " + (x.group ? x.group.label : "") + "으로 바뀐 코드와 이어집니다. 호출 경로에는 나타나지 않는 결합입니다." : memo(() => !!isEn())() ? "Reaches changed function " + F[x.via].name + (x.kind === "ind" ? " across a channel or network boundary." : " via direct call chain.") : "바뀐 함수 " + F[x.via].name + (x.kind === "ind" ? "까지 채널이나 네트워크를 건너 닿습니다." : "까지 호출로 바로 닿습니다.");
            })());
            createRenderEffect((_p$) => {
              var _v$10 = "verb " + x.c.verb, _v$11 = "kchip k-" + x.kind;
              _v$10 !== _p$.e && className(_el$180, _p$.e = _v$10);
              _v$11 !== _p$.t && className(_el$185, _p$.t = _v$11);
              return _p$;
            }, {
              e: void 0,
              t: void 0
            });
            return _el$178;
          })()
        }), null);
        return _el$175;
      })(), memo(() => memo(() => shownI() < D.impact.length)() ? null : (() => {
        const shownT = progressive(D.tests.length, IMPACT_STEP.tests[0], IMPACT_STEP.tests[1], true);
        return [(() => {
          var _el$190 = _tmpl$49(), _el$191 = _el$190.firstChild, _el$192 = _el$191.nextSibling, _el$193 = _el$192.firstChild, _el$194 = _el$193.nextSibling;
          insert(_el$191, () => tr("다시 돌릴 테스트 ", "Tests to Run "), null);
          insert(_el$191, (() => {
            var _c$24 = memo(() => D.verdict === "full");
            return () => _c$24() ? tr("(전체 실행 · 아래는 그래프 선택 결과)", "(Full suite · graph selection shown below)") : D.tests.length + tr("개", "");
          })(), null);
          insert(_el$190, (() => {
            var _c$25 = memo(() => !!D.tests.length);
            return () => _c$25() ? (() => {
              var _el$202 = _tmpl$532(), _el$203 = _el$202.firstChild, _el$204 = _el$203.firstChild, _el$205 = _el$204.firstChild, _el$206 = _el$205.firstChild, _el$207 = _el$206.nextSibling, _el$208 = _el$207.nextSibling, _el$209 = _el$204.nextSibling;
              insert(_el$206, () => tr("테스트", "Test"));
              insert(_el$207, () => tr("종류", "Kind"));
              insert(_el$208, () => tr("고른 이유", "Reason"));
              insert(_el$209, createComponent(For, {
                get each() {
                  return D.tests.slice(0, shownT());
                },
                children: (t) => (() => {
                  var _el$210 = _tmpl$54(), _el$211 = _el$210.firstChild, _el$212 = _el$211.nextSibling, _el$213 = _el$212.nextSibling;
                  insert(_el$211, () => t.name);
                  insert(_el$212, () => t.kind);
                  insert(_el$213, () => reasonText(t.reason));
                  createRenderEffect(() => className(_el$213, "r" + (t.reason.kind === "data" ? " data" : "")));
                  return _el$210;
                })()
              }));
              return _el$202;
            })() : (() => {
              var _el$214 = _tmpl$46();
              insert(_el$214, () => tr("바뀐 함수에 닿는 테스트가 없습니다.", "No tests reach the changed functions."));
              return _el$214;
            })();
          })(), _el$192);
          insert(_el$190, (() => {
            var _c$26 = memo(() => D.verdict === "full");
            return () => _c$26() ? (() => {
              var _el$215 = _tmpl$522();
              insert(_el$215, () => isEn() ? "All " + total + " tests run at PR stage." : "PR 단계에서는 테스트 " + total + "개를 모두 돌립니다.");
              return _el$215;
            })() : memo(() => !!D.skipped.length)() ? (() => {
              var _el$216 = _tmpl$55(), _el$217 = _el$216.firstChild, _el$218 = _el$217.nextSibling;
              insert(_el$217, (() => {
                var _c$28 = memo(() => !!isEn());
                return () => _c$28() ? "Skipped " + D.skipped.length + " unaffected tests" : "이번에 건너뛰는 테스트 " + D.skipped.length + "개";
              })());
              insert(_el$218, () => D.skipped.map((t) => t.name).join(", "));
              return _el$216;
            })() : null;
          })(), _el$192);
          insert(_el$193, () => D.testCommand);
          _el$194.$$click = (ev) => copyCommand(ev.currentTarget);
          insert(_el$194, () => tr("복사", "Copy"));
          return _el$190;
        })(), (() => {
          var _el$195 = _tmpl$50(), _el$196 = _el$195.firstChild, _el$197 = _el$196.nextSibling;
          insert(_el$196, () => tr("판정 규칙", "Policy Rules"));
          insert(_el$197, () => D.rules.map((r) => (() => {
            var _el$219 = _tmpl$56(), _el$220 = _el$219.firstChild, _el$221 = _el$220.nextSibling, _el$222 = _el$221.nextSibling;
            insert(_el$220, (() => {
              var _c$29 = memo(() => !!r.hit);
              return () => _c$29() ? memo(() => r.level === "full")() ? tr("전체 실행", "Full run") : memo(() => r.level === "widen")() ? tr("범위 넓힘", "Widen") : tr("참고", "Info") : tr("해당 없음", "Clear");
            })());
            insert(_el$221, () => ruleLabel(r.id));
            insert(_el$222, () => ruleDetail(r));
            createRenderEffect(() => className(_el$219, r.hit ? "hit " + r.level : ""));
            return _el$219;
          })()));
          return _el$195;
        })(), (() => {
          var _el$198 = _tmpl$51(), _el$199 = _el$198.firstChild, _el$200 = _el$199.nextSibling;
          insert(_el$199, () => tr("바뀐 파일과 함수", "Changed Files & Functions"));
          insert(_el$200, () => D.files.map((f) => (() => {
            var _el$223 = _tmpl$57(), _el$224 = _el$223.firstChild, _el$225 = _el$224.nextSibling, _el$226 = _el$225.firstChild, _el$227 = _el$225.nextSibling, _el$228 = _el$227.firstChild;
            insert(_el$224, () => f.path);
            insert(_el$225, () => f.add, null);
            insert(_el$227, () => f.del, null);
            insert(_el$223, one ? null : (() => {
              var _el$229 = _tmpl$58();
              insert(_el$229, () => f.sha);
              return _el$229;
            })(), null);
            return _el$223;
          })()));
          insert(_el$198, (() => {
            var _c$27 = memo(() => !!ch.length);
            return () => _c$27() ? (() => {
              var _el$230 = _tmpl$59();
              insert(_el$230, () => ch.map((id) => (() => {
                var _el$231 = _tmpl$60(), _el$232 = _el$231.firstChild;
                _el$231.$$click = () => inspectLink(id);
                setAttribute(_el$231, "data-inspect", id);
                insert(_el$232, () => dlabel(D.st[id]));
                insert(_el$231, createComponent(FnName, {
                  get n() {
                    return F[id].name;
                  }
                }), null);
                createRenderEffect(() => className(_el$232, "dchip d-" + D.st[id]));
                return _el$231;
              })()));
              return _el$230;
            })() : (() => {
              var _el$233 = _tmpl$46();
              insert(_el$233, (() => {
                var _c$30 = memo(() => !!isEn());
                return () => _c$30() ? "No " + langWord() + " functions changed (only non-function or build/lock files)." : memo(() => !!cFamily())() ? "바뀐 " + langWord() + " 함수가 없습니다. 바뀐 것은 빌드 설정 같은 함수 밖의 파일뿐입니다." : "바뀐 Rust 함수가 없습니다. 바뀐 것은 의존성 잠금 파일뿐입니다.";
              })());
              return _el$233;
            })();
          })(), null);
          return _el$198;
        })(), (() => {
          var _el$201 = _tmpl$522();
          insert(_el$201, () => tr("머지 후에는 전체 CI를 한 번 더 돌립니다. 거기서 실패한 테스트가 이 선택에서 빠져 있었다면 놓침으로 기록하고, 원인을 판정 규칙에 더합니다.", "Full CI runs again post-merge; any failure missed by selection is logged and added to policy rules."));
          return _el$201;
        })()];
      })())];
    });
  }
  delegateEvents(["click"]);

  // src/app/main.tsx
  var _tmpl$61 = /* @__PURE__ */ template(`<button type=button>`);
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
  function indexWhileIdle(s) {
    const idle = (f) => {
      if (typeof requestIdleCallback === "function") requestIdleCallback(f);
      else setTimeout(f, 100);
    };
    const step = (d) => {
      if (snap() !== s) return;
      do {
        if (ENG.prepareSearch(s, 1e3)) return;
      } while (d && d.timeRemaining() > 15);
      idle(step);
    };
    requestAnimationFrame(() => idle(step));
  }
  function selectCommits(P) {
    const {
      COMMITS
    } = ctx();
    setHh(COMMITS.length - 1);
    setHb(Math.max(0, COMMITS.length - 2));
    setDiffOn(COMMITS.length > 1);
    if (P) {
      const at = (sha) => {
        if (!sha) return -1;
        const first = COMMITS.findIndex((c) => c.sha.startsWith(sha));
        return first >= 0 && COMMITS.some((c, i) => i > first && c.sha.startsWith(sha)) ? -1 : first;
      };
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
  }
  function updateHeaderText(en) {
    const ui = ctx().DATA.ui || {};
    $3("#q").placeholder = en ? "Search symbols, paths, or behavior" : ui.searchPlaceholder || "심볼·경로·동작으로 코드 검색";
    $3("#sform button").textContent = en ? "Find" : "찾기";
    $3(".spop-h").textContent = en ? "Sample queries" : "추천 질의";
    $3("#hnote").textContent = en ? "Click a commit to compare against its parent." : "커밋을 누르면 바로 앞 커밋과 비교합니다.";
    $3("#hbase-lb").textContent = en ? "Base" : "기준";
    $3("#hhead-lb").textContent = en ? "Head" : "비교";
    $3("#cfilter").placeholder = en ? "Filter commands" : "커맨드 거르기";
  }
  function updateViewText(en) {
    $3("#vt-impact").textContent = en ? "Impact" : "영향 범위";
    $3("#vt-graph").textContent = en ? "Graph" : "그래프 지도";
    $3("#vt-tree").textContent = en ? "Call Tree" : "호출 트리";
    $3("#d3").textContent = en ? "Depth 3" : "3단계";
    $3("#dall").textContent = en ? "All" : "모두";
    $3("#d1").textContent = en ? "Collapse" : "접기";
    $3("#optsum-lb").textContent = en ? "Summaries" : "요약 보기";
    $3("#opthub-lb").textContent = en ? "Hide shared utils" : "공통 유틸 숨기기";
  }
  function updateGraphText(en) {
    $3("#gs-cmd").textContent = en ? "Command" : "이 커맨드";
    $3("#gs-all").textContent = en ? "Repository" : "전체 저장소";
    $3("#gemph-lb").textContent = en ? "Highlight path" : "경로 강조";
    $3("#gz-fit").textContent = en ? "Fit" : "맞춤";
    $3("#gz-sel").textContent = en ? "Focus" : "선택";
    $3("#gleg-btn").textContent = en ? "Legend" : "범례";
  }
  function updateLegendText(en, cf) {
    $3("#lg-up").textContent = en ? "Upstream callers" : "상류 호출 경로";
    $3("#lg-down").textContent = en ? "Downstream callees" : "하류 호출 대상";
    $3("#lg-add").textContent = en ? "Added" : "추가";
    $3("#lg-mod").textContent = en ? "Modified" : "수정";
    $3("#lg-del").textContent = en ? "Deleted" : "삭제";
    $3("#gleg-hint").textContent = en ? "Drag to pan · Scroll to zoom · Click any node to inspect details and source" : "드래그로 이동 · 휠로 확대/축소 · 노드를 누르면 우측 인스펙터에 상세와 코드가 열립니다";
    document.querySelectorAll(".ek.ek-mw").forEach((e) => {
      e.textContent = en ? "Middleware" : "미들웨어";
    });
    document.querySelectorAll(".ek.ek-dyn").forEach((e) => {
      e.textContent = cf ? en ? "Virtual" : "가상 호출" : en ? "dyn impl" : "dyn 구현체";
    });
    document.querySelectorAll(".ek.ek-chan").forEach((e) => {
      e.textContent = en ? "Channel · Task" : "채널 · 태스크";
    });
    document.querySelectorAll(".ek.ek-net").forEach((e) => {
      e.textContent = en ? "Network" : "네트워크";
    });
  }
  function centerTimeline() {
    const tl = $3("#timeline"), pressed = tl.querySelector('[aria-pressed="true"]');
    if (pressed && pressed.parentElement && tl.scrollWidth > tl.clientWidth) tl.scrollLeft = pressed.parentElement.offsetLeft - tl.clientWidth / 2 + pressed.offsetWidth / 2;
  }
  function mountPanels() {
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
        var _el$ = _tmpl$61();
        _el$.$$click = () => {
          $3("#spop").hidden = true;
          runSearch(s);
        };
        insert(_el$, s);
        createRenderEffect(() => setAttribute(_el$, "data-sample", i()));
        return _el$;
      })()
    }), $3("#samples"));
    createEffect(() => {
      const S = snap(), ts = $3("#tstats");
      $3("#gs-cmd").disabled = !S.CMDS.length;
      ts.textContent = isEn() ? S.CMDS.length.toLocaleString() + " cmds · " + Object.keys(S.F).length.toLocaleString() + " fns" : "커맨드 " + S.CMDS.length.toLocaleString() + " · 함수 " + Object.keys(S.F).length.toLocaleString();
      ts.hidden = false;
    });
    createEffect(() => {
      const C2 = ctx().COMMITS, on = diffOn(), B = hb(), Hd = hh(), D = diff();
      const opt = (i, sel2) => '<option value="' + i + '"' + (sel2 ? " selected" : "") + ">" + esc(C2[i].sha.slice(0, 12)) + " " + esc(C2[i].title) + "</option>";
      const base = $3("#hbase"), head = $3("#hhead"), btn = $3("#hdiff");
      base.innerHTML = C2.map((_, i) => i < C2.length - 1 ? opt(i, i === B) : "").join("");
      head.innerHTML = C2.map((_, i) => i ? opt(i, i === Hd) : "").join("");
      base.disabled = head.disabled = !on;
      btn.setAttribute("aria-pressed", String(on));
      btn.textContent = on ? tr("비교 켜짐", "Diff On") : tr("비교 꺼짐", "Diff Off");
      const ht = $3("#hist-toggle");
      const range = on ? C2[B].sha.slice(0, 7) + ".." + C2[Hd].sha.slice(0, 7) : C2[Hd].sha.slice(0, 7);
      const vd = on && D ? " v-" + D.verdict : "";
      ht.innerHTML = '<span class="hdot' + vd + '" aria-hidden="true"></span><span>' + esc(range) + '</span><svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M2 3.5L5 6.5L8 3.5" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>';
      requestAnimationFrame(centerTimeline);
    });
    let booted = false;
    createEffect(() => {
      const l = lang(), en = l === "en", cf = cFamily();
      document.documentElement.lang = l;
      $3("#lang-toggle").dataset.lang = l;
      updateHeaderText(en);
      updateViewText(en);
      updateGraphText(en);
      updateLegendText(en, cf);
      if (booted) {
        renderTree();
        markSelected(inspected());
        clearCachedLayouts();
        if (view() === "graph") renderGraph(true);
        refreshChartI18n();
      }
      booted = true;
    });
    createEffect(() => {
      $3("#dlegend").hidden = !diff();
    });
    createEffect(() => {
      const open = resultsOpen();
      $3("#results").hidden = !open;
      if (open) $3("#spop").hidden = true;
    });
    createEffect(() => indexWhileIdle(snap()));
  }
  function bindControls() {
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
    on("lang-toggle", toggleLang);
    $3("#hbase").addEventListener("change", (e) => chooseBase(+e.target.value));
    $3("#hhead").addEventListener("change", (e) => chooseHead(+e.target.value));
    $3("#sform").addEventListener("submit", (ev) => {
      ev.preventDefault();
      $3("#spop").hidden = true;
      const q = $3("#q").value.trim();
      if (q) runSearch(q);
    });
    const qEl = $3("#q"), spop = $3("#spop");
    const syncSamples = () => {
      spop.hidden = !(ctx().SAMPLES.length && !resultsOpen() && !qEl.value.trim() && document.activeElement === qEl);
    };
    qEl.addEventListener("focus", syncSamples);
    qEl.addEventListener("input", syncSamples);
    const histBtn = $3("#hist-toggle"), histEl = $3("#hist");
    histBtn.addEventListener("click", () => {
      const open = histEl.hidden;
      histEl.hidden = !open;
      histBtn.setAttribute("aria-expanded", String(open));
      if (open) requestAnimationFrame(centerTimeline);
    });
    const themeBtn = $3("#theme-toggle");
    const syncTheme = () => {
      themeBtn.setAttribute("aria-pressed", String(document.documentElement.dataset.theme === "light"));
    };
    syncTheme();
    themeBtn.addEventListener("click", () => {
      const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
      document.documentElement.dataset.theme = next;
      try {
        localStorage.setItem("repo-atlas-theme", next);
      } catch {
      }
      syncTheme();
    });
    const legBtn = $3("#gleg-btn"), legPop = $3("#gleg-pop");
    legBtn.addEventListener("click", () => {
      const open = legPop.hidden;
      legPop.hidden = !open;
      legBtn.setAttribute("aria-expanded", String(open));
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
      if (!t.closest(".searchbox")) spop.hidden = true;
      if (!t.closest("button") && !t.closest(".searchbox")) setResultsOpen(false);
      if (!legPop.hidden && !t.closest("#gleg-pop") && !t.closest("#gleg-btn")) {
        legPop.hidden = true;
        legBtn.setAttribute("aria-expanded", "false");
      }
    });
    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        setResultsOpen(false);
        spop.hidden = true;
        legPop.hidden = true;
        legBtn.setAttribute("aria-expanded", "false");
      }
    });
    let rzT;
    window.addEventListener("resize", () => {
      clearTimeout(rzT);
      rzT = setTimeout(() => {
        if (view() === "graph") fit();
      }, 150);
    });
  }
  function showHeader() {
    const {
      DATA,
      COMMITS
    } = ctx(), UI0 = DATA.ui || {}, HAS_HIST = COMMITS.length > 1;
    document.title = "Repo Atlas · " + DATA.repo.name;
    $3("#reponame").textContent = DATA.repo.name;
    if (DATA.repo.badge) {
      $3("#badge").textContent = DATA.repo.badge;
      $3("#badge").hidden = false;
    }
    if (cFamily()) document.body.classList.add("cfam");
    if (UI0.catalogNote) {
      $3("#catnote").textContent = UI0.catalogNote;
      $3("#catnote").hidden = false;
    }
    $3("#hist-toggle").hidden = !HAS_HIST;
    $3("#hist").hidden = true;
    $3("#vt-impact").hidden = !HAS_HIST;
  }
  function selectInitialView(V0, [C0, F0]) {
    if (!C0) {
      renderTree();
      setView("graph", "all");
      if (F0) inspect(F0);
    } else {
      selectCmd(C0, true);
      reveal(C0, F0, false);
      setView(V0 === "tree" ? "tree" : V0 === "graph" || V0 === "graph-all" || ctx().COMMITS.length <= 1 ? "graph" : "impact", V0 === "graph-all" ? "all" : "cmd");
    }
    startChart(V0);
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
    selectCommits(P);
    const UI0 = DATA.ui || {}, START = UI0.start || {}, pc = P && P.get("c"), pf = P && P.get("f");
    const firstPick = (S) => {
      const C0 = pc && S.CMD[pc] ? pc : START.command && S.CMD[START.command] ? START.command : S.CMDS[0]?.id ?? "";
      const F0 = pf && S.F[pf] ? pf : !pc && START.function && S.F[START.function] ? START.function : C0 ? S.CMD[C0].root : Object.keys(S.F)[0] ?? "";
      return [C0, F0];
    };
    const warm = (S) => {
      const [C0, F0] = firstPick(S);
      if (!C0) return;
      ENG.cmdStats(S, catalogTop(S));
      ENG.summary(S, C0);
      ENG.shortest(S, C0).has(F0);
    };
    await loadFirst(help, warm);
    createRoot(mountPanels);
    bindControls();
    showHeader();
    selectInitialView(P ? P.get("v") || "" : H0, firstPick(snap()));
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
