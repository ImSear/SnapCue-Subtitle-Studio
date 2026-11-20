LPeg 0.10 (`lpeg.c` + `lpeg.h`): biblioteca C de patrones PEG que el
compilador de MoonScript necesita (`require "lpeg"`). Copiada sin cambios de
Aegisub (BSD-3, `libaegisub/lua/modules/`), que a su vez empaqueta LPeg de
Lua.org & PUC-Rio (licencia MIT, ver LICENSE-lpeg.txt).

El host la compila con el mismo LuaJIT embebido (`build.rs`, crate `cc`) y la
registra en `package.preload["lpeg"]`; no hay dependencias externas en tiempo
de ejecución.
