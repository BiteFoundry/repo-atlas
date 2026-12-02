from __future__ import annotations

import functools
import sys
from contextlib import nullcontext
from functools import cached_property
from typing import Iterable, Iterator, Mapping, Optional, Self, Sequence, Union

from .wave_imports import *
from . import wave_lazy

if sys.platform:
    class Action:
        def __new__(cls):
            return super().__new__(cls)

        def run(self):
            return leaf()

class Sub(Action):
    def __init__(self):
        pass

    def __call__(self):
        return self.run()

    def run(self):
        return 2

class Child(Sub):
    def __call__(self):
        return self.run()

    def run(self):
        return 3

class Sibling(Action):
    def run(self):
        return 4

class Failure(Exception):
    def recover(self):
        return leaf()

class OtherFailure(Failure):
    def recover(self):
        return 2

class Runner:
    action_type: type[Sub] = Sub
    actions: Sequence[Action]

    def __init__(self):
        self.__post_init__()

    def __post_init__(self):
        self.actions = [self.action_type()]

    try:
        def configure(self):
            self.extra = Sibling()
    except Exception:
        pass

    @cached_property
    def action(self) -> Sibling:
        return self.extra

    @functools.cached_property
    def result(self):
        return self.action.run()

    def identity(self) -> Self:
        return self

    def chain(self):
        return self

    def visit(self, callback):
        def middle():
            def inner():
                return callback(self.actions[0]) + self.result
            return inner
        return middle()()

def decorate():
    def decorator(callback):
        return callback(Sub())
    return decorator

def invoke(action: Union[Optional[Sub], Sibling]):
    return action.run()

def callable_action(action: Sub | None):
    return action()

def positional(action, /):
    return action.run()

def sequence() -> Iterator[Action]:
    return iter([Sibling()])

with nullcontext():
    def exercise_pairs(items: Iterable[tuple[Action, Action]], mapping: Mapping[str, Action]):
        for key, value in items:
            key.run()
            value.run()
        for _, value in mapping.items():
            value.run()
        mapping["item"].run()

def narrow(value: Action | None):
    if isinstance(value, Sub):
        value()
    if isinstance(value, (Sub, Sibling)):
        value.run()
    value.run()

def static_attribute():
    assert wave_lazy.known == 3
    wave_lazy.marker = 7

def exact_dispatch():
    exact = Sub()
    exact.run()
    exact()
    return exact

def exercise():
    exact = exact_dispatch()
    static_attribute()
    positional(exact)
    invoke(Sibling())
    callable_action(Child())
    narrow(exact)
    start("ok")
    leaf()
    assert wave_lazy.dynamic == dynamic
    runner = Runner().identity().chain()
    runner.configure()
    runner.visit(invoke)
    decorate()(positional)
    for action in runner.actions:
        action.run()
    for action in sequence():
        action.run()
    locals_: list[Action] = [Sibling()]
    for action in locals_:
        action.run()
    exercise_pairs([(Action(), exact)], {"item": exact})
    try:
        raise Failure()
    except (Failure, OtherFailure) as exc:
        exc.recover()
    try:
        raise OtherFailure()
    except OtherFailure as exc:
        exc.recover()
