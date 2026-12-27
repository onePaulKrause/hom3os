@echo off
rem HOM3OS in a window. It runs in QEMU, a free program: README.txt says how to get it.
setlocal
cd /d "%~dp0"
if not exist hom3os-vm.bin goto unpack
if not exist hom3os-disk.qcow2 goto unpack
set "Q="
for %%p in (qemu-system-aarch64.exe) do set "Q=%%~$PATH:p"
if not defined Q if exist "%ProgramFiles%\qemu\qemu-system-aarch64.exe" set "Q=%ProgramFiles%\qemu\qemu-system-aarch64.exe"
if not defined Q goto noqemu
set N=4
if %NUMBER_OF_PROCESSORS% LSS 4 set N=%NUMBER_OF_PROCESSORS%
echo HOM3OS opens in a window of its own. Leave this one open meanwhile.
echo To end it: in HOM3OS, SYS and then Shut down (two clicks). That saves first.
"%Q%" -name HOM3OS -machine virt,gic-version=3,highmem=off -accel tcg,thread=multi -cpu cortex-a72 -smp %N% -m 3072M -kernel hom3os-vm.bin -append "hom3os.display=on hom3os.screen=1280x720" -drive if=none,id=card,file=hom3os-disk.qcow2,format=qcow2 -device virtio-blk-device,drive=card -device ramfb -device virtio-tablet-device -device virtio-keyboard-device -device virtio-rng-device -nic none -monitor none -serial file:hom3os-log.txt
if %ERRORLEVEL% EQU 0 exit /b 0
echo.
echo QEMU stopped with an error: the lines above say why.
pause
exit /b 1
:unpack
echo The other files are missing here. Unpack the whole zip first: right-click it,
echo choose "Extract All", then start this file from the new folder.
pause
exit /b 1
:noqemu
echo HOM3OS runs in QEMU, a free program, and this PC doesn't have it yet.
echo Type this line here and press Enter. When it's done, start this file again.
echo.
echo     winget install SoftwareFreedomConservancy.QEMU
echo.
cmd /k
