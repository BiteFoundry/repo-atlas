from threading import Thread as WorkerThread
from functools import partial
import asyncio

def helper(value=1):
    """Return the supplied value.
    The input is returned unchanged.

    This paragraph stays out of the Atlas doc.
    """
    return value

def alternate():
    return 2

OPS = {"ok": helper, "alt": alternate}

class Helper:
    def work(self):
        return helper()

class Root:
    def invoke(self):
        return self.work()

    def work(self):
        return alternate()

class Left(Root):
    pass

class Right(Root):
    def work(self):
        return helper()

class Worker(Left, Right):
    def __init__(self):
        self.helper = Helper()

    def via_super(self):
        return super().invoke()

    def run(self):
        return self.via_super() + self.helper.work()

    @classmethod
    def classify(cls):
        return cls.construct()

    @staticmethod
    def construct():
        return Worker()

    @property
    def ready(self):
        return self.helper.work()

def typed(receiver: "Helper"):
    instance: Helper = receiver
    return instance.work()

def factory() -> Helper:
    return Helper()

def launch(key):
    worker = Worker()
    fn = helper
    return worker.run() + fn() + OPS[key]() + typed(factory()) + OPS["ok"]()

def callbacks():
    list(map(helper, [1]))
    list(filter(helper, [1]))
    sorted([1], key=helper)
    partial(helper)
    WorkerThread(target=helper)

async def task():
    return helper()

async def spawn():
    return asyncio.create_task(task())

def test_launch():
    assert launch("ok") == 6
