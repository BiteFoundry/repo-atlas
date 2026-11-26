#include "tk/signals.hpp"

#include <signal.h>

#include <csignal>

namespace tk {

volatile std::sig_atomic_t g_stop = 0;
volatile std::sig_atomic_t g_reloads = 0;
volatile std::sig_atomic_t g_info = 0;

extern "C" void tk_on_stop(int) { g_stop = 1; }

namespace {

void on_reload(int) { g_reloads = g_reloads + 1; }

void on_info(int, siginfo_t *info, void *) { g_info = info ? info->si_signo : -1; }

void on_never(int) { g_stop = 2; }

}  // namespace

namespace events {

int last = 0;

// Not the C library's signal(): records an event code
int signal(int code) {
  last = code;
  return code;
}

}  // namespace events

void install_handlers() {
  std::signal(SIGINT, tk_on_stop);
  ::signal(SIGTERM, &tk_on_stop);
  ::signal(SIGPIPE, SIG_IGN);

  struct sigaction sa {};
  sa.sa_handler = on_reload;
  sigemptyset(&sa.sa_mask);
  sigaction(SIGHUP, &sa, nullptr);

  struct sigaction si {};
  si.sa_flags = SA_SIGINFO;
  si.sa_sigaction = on_info;
  sigemptyset(&si.sa_mask);
  sigaction(SIGUSR1, &si, nullptr);

  struct sigaction unused {};
  unused.sa_handler = on_never;
  (void)unused;

  struct sigaction old {};
  sigaction(SIGUSR2, nullptr, &old);

  events::signal(SIGINT);
}

bool stop_requested() { return g_stop != 0; }

int reload_count() { return g_reloads; }

}  // namespace tk
