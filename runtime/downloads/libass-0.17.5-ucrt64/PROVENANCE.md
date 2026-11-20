# libass ucrt64 runtime bundle provisto desde MSYS2

Fecha de provision: 2026-10-16 (local). Fuente: https://mirror.msys2.org/mingw/ucrt64/
Son solo DLLs de runtime, licencias y fonts.conf/conf.d (sin headers ni herramientas).

| paquete | version | sha256 |
|---|---|---|
| mingw-w64-ucrt-x86_64-libass | 0.17.5-1 | 4385fd47a77784478878f0f03f2d9afa59a5ac71facb7cad1dfe19c555e75762 |
| mingw-w64-ucrt-x86_64-freetype | 2.15.0-1 | a9a691f71d1a553099c54ca666e611abfb2b4ff08dae24f2a5af72e22a7e5feb |
| mingw-w64-ucrt-x86_64-fribidi | 1.0.17-1 | 3581ee03cf83a9bb0e98bf688c4f532a29553500e317532d90746de295b0f8a8 |
| mingw-w64-ucrt-x86_64-harfbuzz | 14.6.0-1 | 8781d486c864bf91f482768cc5bd7267e49331636583d9f855af3974e6378e69 |
| mingw-w64-ucrt-x86_64-fontconfig | 2.18.3-1 | d0b364f3ee37e3b6f6c136688ce8fa909bb6d8a69df7e08de1aa40870d9e1d60 |
| mingw-w64-ucrt-x86_64-libiconv | 1.19-1 | 9a500f38c2b91808741c62fae746b3e9110b33a1ecf5c30fa0c66dbedddf7e16 |
| mingw-w64-ucrt-x86_64-libunibreak | 7.0-1 | de657828b41248a2fd67fa6e8348402a61ef130b0444f1f006c6545c43ad86d8 |
| mingw-w64-ucrt-x86_64-expat | 2.9.0-1 | f52364dc874009316e1ee1fe46ee89784594b80d10cbcc1cc856945d575308e0 |
| mingw-w64-ucrt-x86_64-glib2 | 2.90.1-1 | 9a7826349279bcca0c935b01880d812be9de9609aef2205be68fd7a6128c1695 |
| mingw-w64-ucrt-x86_64-graphite2 | 1.3.15-1 | 34ca1f88bff10ef182a6b1c8e5622d5029f13b05748e361af13b552b422ea849 |
| mingw-w64-ucrt-x86_64-libpng | 1.6.59-1 | 7f8448e06eceba8f8ce130390addea49f767bdf8f6b7e7eede8ca6d595e3d3a8 |
| mingw-w64-ucrt-x86_64-zlib | 1.3.2-2 | 841401182976d2f9e17e5c0ebaac51f2a8014140ea53d67625e91c8fb3c85ea0 |
| mingw-w64-ucrt-x86_64-zlib-ng-compat | 2.3.3-2 | b3ca6b437fb154a0fa26652002cdda591498ee4a0e08d91cc653c3702d090f25 |
| mingw-w64-ucrt-x86_64-pcre2 | 10.49-1 | 63172179db724ac71e2439a7981134c1bcab8049bdddfd349b32b8f76ed52d1e |
| mingw-w64-ucrt-x86_64-libffi | 3.8.0-1 | 99ad12f4ecfa00a889ef9c5c0188592368a5bac109d0c508ce4e04f29ea95a76 |
| mingw-w64-ucrt-x86_64-gettext | 0.22.4-3 | adb418766c639868e513ab76a1c4676fc63900a183264e7ffa9c1d21a254c45d |
| mingw-w64-ucrt-x86_64-brotli | 1.2.0-1 | 9cc89665496ea504751476eafba15c71c554aaf3004babc2004f7c07ffd60514 |
| mingw-w64-ucrt-x86_64-bzip2 | 1.0.8-4 | f03a2174034ddd2d96cecd34f617c5f8e2ef86c812b8d2bb3b8875257f2c8bfa |
| mingw-w64-ucrt-x86_64-cc-libs | 16.2.0-6 | d8fff9e62443168bcda8ce746697243519c4f090ea607357ce94feac0bd10a50 |
| mingw-w64-ucrt-x86_64-gcc-libs | 16.2.0-6 | 20b4df1cc16e5c5d38d6510b4fb586a96922b7817d455c0d30c3c1257a88cc9c |
| mingw-w64-ucrt-x86_64-libwinpthread | 14.0.0.r353.g6df76fa52-2 | ec1a46e63d424a90992a14c0996c0b5bb17370af6044380b590d05f725eeb43f |
| mingw-w64-ucrt-x86_64-libgcc | 16.2.0-6 | 80b2497f019977dd9528b1abc8621b1328a0115ab1f724047ccbb56bf323f11d |
| mingw-w64-ucrt-x86_64-libstdc++ | 16.2.0-6 | 33c5e58a85a538cf843a8672991cce591f0231d66da3b66a57629712d64be17f |

Licencias por paquete en licenses/. libass: ISC.
Revisar licencias de dependencias (LGPL fribidi/glib) antes de distribuir junto a la app.