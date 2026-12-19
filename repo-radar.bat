@echo off
setlocal
if exist "%USERPROFILE%\.cargo\bin\repo-radar.exe" (
    "%USERPROFILE%\.cargo\bin\repo-radar.exe" %*
) else (
    "%~dp0target\release\repo-radar.exe" %*
)
exit /b %errorlevel%
