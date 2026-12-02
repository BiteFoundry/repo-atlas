source [file join [file dirname [info script]] lib handlers.tk]
source lib/status.tcl

button .run -text Run -command [list ::ui::run]
menu .m
.m add command -label Save -command {::ui::save}
bind .w <Button-1> {::ui::on_click %x}
button .external -command {::native open}
::ui::register
