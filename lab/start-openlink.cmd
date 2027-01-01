@echo off
title openlink
pwsh -NoProfile -ExecutionPolicy Bypass -File "%~dp0questtest.ps1" -FromSteam -Minutes 600
