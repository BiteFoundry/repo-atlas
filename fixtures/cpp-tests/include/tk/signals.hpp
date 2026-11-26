// Signal handling of the toolkit (installed).
#ifndef TK_SIGNALS_HPP
#define TK_SIGNALS_HPP

namespace tk {

void install_handlers();
bool stop_requested();
int reload_count();

namespace events {
int signal(int code);
}

}  // namespace tk

#endif
