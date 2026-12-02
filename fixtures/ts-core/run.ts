import { entry, leaf, ns } from "./src/barrel.ts";
import { legacy } from "./src/legacy.cjs";

interface Worker { m(): number }
interface Advanced extends Worker {}
class Base<T> {
  m() {
    return leaf("base");
  }
}
class Sub extends Base<string> implements Advanced {
  m() {
    return super.m();
  }
}
class More extends Sub {
  m() {
    return leaf("more");
  }
}

function exact() {
  return new Sub().m();
}

function dispatch(worker: Worker) {
  return worker.m();
}

function narrow(value: unknown) {
  if (value instanceof Sub) {
    return value.m();
  }
}

function closure() {
  const local = () => {
    return ns.leaf("local");
  };
  return local;
}

async function factory() {
  return new Sub();
}

async function run() {
  entry();
  legacy();
  exact();
  dispatch(new More());
  narrow(new Sub());
  const call = closure();
  call();
  const worker = await factory();
  worker.m();
  ["callback"].map(leaf);
}

await run();
