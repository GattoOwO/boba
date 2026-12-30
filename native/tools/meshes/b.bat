@echo off
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
cl /nologo /O2 /EHsc /std:c++17 %1.cpp d3d12.lib dxgi.lib ole32.lib oleaut32.lib /Fe:%1.exe
