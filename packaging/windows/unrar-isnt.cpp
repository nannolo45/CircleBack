// The unrar_sys build script picks its Windows-only files by the machine it
// runs on, so a cross build of the Windows exe from Linux leaves out UnRAR's
// isnt.cpp. This is that file's mingw code (build.rs compiles it only then).
#include <windows.h>

DWORD WinNT()
{
  static int PlatformId=-1;
  static DWORD Major,Minor;
  if (PlatformId==-1)
  {
    OSVERSIONINFO v;
    v.dwOSVersionInfoSize=sizeof(v);
    GetVersionEx(&v);
    PlatformId=v.dwPlatformId;
    Major=v.dwMajorVersion;
    Minor=v.dwMinorVersion;
  }
  return PlatformId==VER_PLATFORM_WIN32_NT ? Major*0x100+Minor : 0;
}

bool IsWindows11OrGreater()
{
  static int Win11=-1;
  if (Win11==-1)
  {
    OSVERSIONINFO v;
    v.dwOSVersionInfoSize=sizeof(v);
    GetVersionEx(&v);
    Win11=v.dwMajorVersion>10 || v.dwMajorVersion==10 && v.dwBuildNumber>=22000;
  }
  return Win11==1;
}
