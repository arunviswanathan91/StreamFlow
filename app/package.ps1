# StreamFLOW — build a self-contained Windows app via jpackage.
#
# Produces an app-image (folder with StreamFLOW.exe + bundled JRE) that includes
# the JavaFX app, BOTH engines' scripts, and two staged runtimes — a portable
# Python (FlowKit, the default engine) and a portable R (for R-based plugins) — so
# the end user needs no Java, Python, or R installed ("fat binary", ~1.5 GB).
#
#   1) when Python deps change:  powershell -File engine\stage-python.ps1
#   2) when R deps change:       powershell -File engine\stage-r-portable.ps1
#   3) build the app:            powershell -File app\package.ps1
#       [-Installer]   also build an .exe/.msi installer (needs WiX on PATH)
#
# NOTE: first run needs validation (jpackage classpath + runtime path resolution).
#
#   -Installer        ALSO wrap the app-image into a Windows .exe installer (needs WiX 3.x on PATH)
#   -SkipSmoke        do not run app\smoke-test.ps1 against the built image (not for releases)
#   -SkipLaunch       smoke test without starting StreamFLOW.exe (no desktop session)
#   -SkipR            build a Python-only fat binary (omit the bundled R runtime / R plugins)
#   -Version <x.y.z>  app version stamped into the package (default 1.2.0)
#
# CI-friendly: if the repo-bundled JDK/Maven are absent it falls back to JAVA_HOME / the `mvn`
# on PATH, and R is skipped automatically when R-Portable has not been staged.
#
# Outputs:  app/target/image/StreamFLOW/              the app-image (always)
#           app/target/dist/StreamFLOW-<version>.exe  the installer (-Installer)
param([switch]$Installer, [switch]$SkipR, [switch]$SkipSmoke, [switch]$SkipLaunch, [string]$Version = "1.2.0")

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path     # app\
$repo = Split-Path -Parent $here

# Prefer the repo-bundled JDK (local dev); fall back to JAVA_HOME (CI). Either must carry jpackage.
$jdk = Join-Path $repo "jdk-25.0.3+9"
if (-not (Test-Path (Join-Path $jdk "bin\jpackage.exe"))) {
    if ($env:JAVA_HOME -and (Test-Path (Join-Path $env:JAVA_HOME "bin\jpackage.exe"))) {
        $jdk = $env:JAVA_HOME
    } else {
        throw "No JDK with jpackage found. Set JAVA_HOME to a JDK 21+ (with jpackage), or place jdk-25.0.3+9 in the repo."
    }
}
# Prefer the repo-bundled Maven; fall back to `mvn` on PATH (CI / system install).
$mvn = Join-Path $repo "apache-maven-3.9.16\bin\mvn.cmd"
if (-not (Test-Path $mvn)) { $mvn = "mvn" }

$env:JAVA_HOME = $jdk
$env:PATH = "$jdk\bin;$env:PATH"
$env:MAVEN_OPTS = "-Djavax.net.ssl.trustStoreType=Windows-ROOT -Djavax.net.ssl.trustStore=NUL"

# R is optional: bundle it only when R-Portable has been staged and -SkipR was not passed.
$rportable = Join-Path $here "target\R-Portable"
$bundleR = (-not $SkipR) -and (Test-Path (Join-Path $rportable "bin\Rscript.exe"))
if (-not $bundleR) {
    Write-Host "R-Portable not bundled (-SkipR or not staged) -> Python-only fat binary; R plugins unavailable."
}

$pyportable = Join-Path $here "target\python"
if (-not (Test-Path (Join-Path $pyportable "python.exe"))) {
    throw "Portable Python not staged. Run: powershell -File engine\stage-python.ps1"
}

# 1) Build the jar + collect runtime dependencies into target\libs.
# NOTE: deliberately NOT `mvn clean` — target\python (stage-python.ps1) and target\R-Portable
# (the release workflow) are staged INTO target before this runs, and `clean` would delete them,
# producing an installer with no engine. Remove only the Maven build outputs instead.
#
# Removal is retried: background file scanners keep handles open on recently written files, so a
# delete right after a previous build can fail with "because it is being used by another
# process". Typical culprits are archive tools' background helpers, cloud-sync clients,
# search indexers and antivirus. Retrying beats aborting the build.
# To identify a persistent holder, query the Restart Manager API for the locked file.
function Remove-BuildDir([string]$path) {
    if (-not (Test-Path $path)) { return }
    for ($try = 1; $try -le 5; $try++) {
        try {
            Remove-Item -Recurse -Force $path -ErrorAction Stop
            return
        } catch {
            if ($try -eq 5) {
                throw ("Could not delete $path after 5 attempts: " + $_.Exception.Message +
                       "`nA file in it is locked by a background scanner (archive tool, cloud sync, antivirus, indexer)." +
                       "`nClose that process (or exclude app\target from it) and retry.")
            }
            Write-Host ("  locked, retrying in 3s ({0}/5): {1}" -f $try, (Split-Path $path -Leaf))
            Start-Sleep -Seconds 3
        }
    }
}

# NOTE: "content" is deliberately absent - it is staged under $env:TEMP now (see step 2). A tree
# left at target\content by an older build is stale and intentionally ignored.
foreach ($d in @("classes", "test-classes", "libs", "dist", "image",
                 "generated-sources", "maven-status", "surefire-reports")) {
    Remove-BuildDir (Join-Path $here "target\$d")
}
Get-ChildItem (Join-Path $here "target") -Filter "streamflow-*.jar" -ErrorAction SilentlyContinue |
    Remove-Item -Force -ErrorAction SilentlyContinue

Write-Host "Building jar + collecting dependencies…"
& $mvn -B -f (Join-Path $here "pom.xml") package `
    dependency:copy-dependencies "-DoutputDirectory=target/libs" "-DincludeScope=runtime" "-DskipTests=true"
if ($LASTEXITCODE -ne 0) { throw "Maven build failed (exit $LASTEXITCODE)." }
# Resolve the built jar by pattern so the script isn't tied to a hard-coded version string.
$jar = Get-ChildItem (Join-Path $here "target") -Filter "streamflow-*.jar" | Select-Object -First 1
if (-not $jar) { throw "Built jar not found in target\." }
$jarName = $jar.Name
Copy-Item $jar.FullName (Join-Path $here "target\libs\") -Force

# 2) Stage app content (engine scripts + portable Python + R-Portable) next to the launcher.
#    Excludes engine/vendor (R package SOURCE — only needed at R-Portable stage time)
#    and engine/py-env (the dev venv — the relocatable target\python is bundled instead).
#    Staged OUTSIDE the repo, under $env:TEMP. This tree is a throwaway ~1 GB copy of the portable
#    Python; writing it into app\target meant a background file scanner could hold handles on
#    the freshly written files and break the NEXT build's cleanup, and (because this repo sits in
#    a synced folder) that gigabyte got synced as pure build output. jpackage does not care where it lives.
#    IMPORTANT: --app-content copies the given directory INTO the image keeping its NAME, so the
#    leaf MUST stay "content" - the launcher looks for <image>\content. Staging it as
#    "streamflow-content-<pid>" produced an image with <image>\streamflow-content-1234\ and an
#    app that could not find its engine. Hence <temp>\streamflow-pkg-<pid>\content.
$stageRoot = Join-Path $env:TEMP ("streamflow-pkg-" + $PID)
$content   = Join-Path $stageRoot "content"
# Sweep any tree left behind by an earlier failed run.
Get-ChildItem $env:TEMP -Directory -Filter "streamflow-pkg-*" -ErrorAction SilentlyContinue |
    ForEach-Object { Remove-Item -Recurse -Force $_.FullName -ErrorAction SilentlyContinue }
if (Test-Path $content) { Remove-Item -Recurse -Force $content }
New-Item -ItemType Directory -Force -Path $content | Out-Null
robocopy (Join-Path $repo "engine") (Join-Path $content "engine") /E /XD "vendor" "py-env" "__pycache__" /NFL /NDL /NJH /NJS | Out-Null
robocopy $pyportable (Join-Path $content "python") /E /NFL /NDL /NJH /NJS | Out-Null
if ($bundleR) { robocopy $rportable (Join-Path $content "R-Portable") /E /NFL /NDL /NJH /NJS | Out-Null }

# 3) jpackage app-image (JavaFX runs from the classpath; the openjfx win jars carry natives).
#    The image is ALWAYS built first, into target\image, and the installer (step 5) is made FROM
#    it. That way the thing the smoke test checked is byte-for-byte the thing that ships, and
#    target\dist holds nothing but the installer.
$imageRoot = Join-Path $here "target\image"
$dist      = Join-Path $here "target\dist"
Remove-BuildDir $imageRoot
Remove-BuildDir $dist
# NOTE: --main-class is org.streamflow.Launcher, NOT StreamFlowApp. jpackage puts the OpenJFX jars
# on the CLASSPATH, and the JVM refuses to launch a main class that extends Application in that
# configuration ("JavaFX runtime components are missing"). Because StreamFLOW.exe is a windowed
# binary with no console, that error is invisible and the app just does nothing when clicked.
# Launcher does not extend Application. Do not point this back at StreamFlowApp.
#
# NOTE: jpackage places --app-content at the IMAGE ROOT, while $APPDIR is <image>/app - so the
# bundled engine lives at <image>\content, one level UP from $APPDIR. An earlier build passed
# "-Dstreamflow.appDir=$APPDIR\content", a directory that never exists, so the packaged app could
# not find its engine or Python at all. Do not "simplify" the ..\ away.
Write-Host "Running jpackage (app-image)…"
& (Join-Path $jdk "bin\jpackage.exe") `
    --type "app-image" `
    --name "StreamFLOW" `
    --app-version $Version `
    --input (Join-Path $here "target\libs") `
    --main-jar $jarName `
    --main-class "org.streamflow.Launcher" `
    --app-content $content `
    --icon (Join-Path $repo "build\icon.ico") `
    --dest $imageRoot `
    --java-options "-Dstreamflow.appDir=`$APPDIR\..\content" `
    --java-options "-Dstreamflow.engine.kind=python" `
    --vendor "StreamFLOW"
if ($LASTEXITCODE -ne 0) { throw "jpackage (app-image) failed (exit $LASTEXITCODE)." }

# jpackage has copied the content tree into the image; the staging copy is no longer needed.
Remove-Item -Recurse -Force $stageRoot -ErrorAction SilentlyContinue

$image = Join-Path $imageRoot "StreamFLOW"

# 4) Smoke-test the image itself: bundled engine answers, StreamFLOW.exe really starts. A green
#    `mvn test` says nothing about either - see app\smoke-test.ps1 for the history.
if ($SkipSmoke) {
    Write-Warning "Smoke test SKIPPED (-SkipSmoke). Do not release this build."
} else {
    $smokeArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", (Join-Path $here "smoke-test.ps1"), "-Image", $image)
    if ($SkipLaunch) { $smokeArgs += "-SkipLaunch" }
    & powershell.exe @smokeArgs
    if ($LASTEXITCODE -ne 0) { throw "Smoke test failed (exit $LASTEXITCODE) - not packaging a broken image." }
}

# 5) Installer, built from the image that was just tested.
#    --win-upgrade-uuid is FIXED so a newer version upgrades the installed one in place instead of
#    installing beside it. Never change it. Per-user install: no administrator prompt.
#    Without --win-menu / --win-shortcut the installer leaves no way to find the app afterwards.
if ($Installer) {
    Write-Host "Running jpackage (exe installer)…"
    & (Join-Path $jdk "bin\jpackage.exe") `
        --type "exe" `
        --app-image $image `
        --name "StreamFLOW" `
        --app-version $Version `
        --vendor "StreamFLOW" `
        --description "StreamFLOW flow cytometry analysis" `
        --icon (Join-Path $repo "build\icon.ico") `
        --license-file (Join-Path $repo "LICENSE") `
        --win-per-user-install `
        --win-dir-chooser `
        --win-menu `
        --win-menu-group "StreamFLOW" `
        --win-shortcut `
        --win-upgrade-uuid "7b0f5c1e-3a94-4d6b-9c58-2f1d6a8e4b17" `
        --dest $dist
    if ($LASTEXITCODE -ne 0) { throw "jpackage (installer) failed (exit $LASTEXITCODE)." }
    $installer = Get-ChildItem $dist -Filter "*.exe" | Select-Object -First 1
    if (-not $installer) { throw "jpackage reported success but left no .exe in $dist." }
    Write-Host ("Installer -> {0} ({1} MB)" -f $installer.FullName, [math]::Round($installer.Length / 1MB))
}

Write-Host "App-image -> $image"
