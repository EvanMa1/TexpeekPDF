; Copyright (C) 2026 EvanMa1 and texpeek contributors
; SPDX-License-Identifier: AGPL-3.0-or-later
;
; What Inno Setup 6 says, in simplified Chinese: it comes without this language.

[LangOptions]
LanguageName=简体中文
LanguageID=$0804
LanguageCodePage=0
DialogFontName=Microsoft YaHei UI
DialogFontSize=9
WelcomeFontName=Microsoft YaHei UI

[Messages]
SetupAppTitle=安装
SetupWindowTitle=安装 - %1
UninstallAppTitle=卸载
UninstallAppFullTitle=卸载 %1

InformationTitle=提示
ConfirmTitle=确认
ErrorTitle=错误

SetupLdrStartupMessage=现在安装 %1。要继续吗？
LdrCannotCreateTemp=无法创建临时文件，安装已中止
LdrCannotExecTemp=无法运行临时文件夹里的文件，安装已中止
HelpTextNote=

LastErrorMessage=%1。%n%n错误 %2：%3
SetupFileMissing=安装文件夹里缺少文件 %1。请补上这个文件，或者重新获取安装程序。
SetupFileCorrupt=安装文件已损坏，请重新获取安装程序。
SetupFileCorruptOrWrongVer=安装文件已损坏，或者与这个版本的安装程序不匹配。请重新获取安装程序。
InvalidParameter=命令行参数无效：%n%n%1
SetupAlreadyRunning=安装程序已经在运行。
WindowsVersionNotSupported=这个程序不支持你电脑上的 Windows 版本。
WindowsServicePackRequired=这个程序需要 %1 Service Pack %2 或更高版本。
NotOnThisPlatform=这个程序不能在 %1 上运行。
OnlyOnThisPlatform=这个程序只能在 %1 上运行。
OnlyOnTheseArchitectures=这个程序只能安装在使用以下处理器架构的 Windows 上：%n%n%1
WinVersionTooLowError=这个程序需要 %1 %2 或更高版本。
WinVersionTooHighError=这个程序不能安装在 %1 %2 或更高版本上。
AdminPrivilegesRequired=安装这个程序需要以管理员身份登录。
PowerUserPrivilegesRequired=安装这个程序需要以管理员或 Power Users 组成员的身份登录。
SetupAppRunningError=%1 正在运行。%n%n请先关闭它的所有窗口，再点「确定」继续，或者点「取消」退出。
UninstallAppRunningError=%1 正在运行。%n%n请先关闭它的所有窗口，再点「确定」继续，或者点「取消」退出。

PrivilegesRequiredOverrideTitle=选择安装方式
PrivilegesRequiredOverrideInstruction=选择安装方式
PrivilegesRequiredOverrideText1=%1 可以为所有用户安装（需要管理员权限），也可以只为你自己安装。
PrivilegesRequiredOverrideText2=%1 可以只为你自己安装，也可以为所有用户安装（需要管理员权限）。
PrivilegesRequiredOverrideAllUsers=为所有用户安装(&A)
PrivilegesRequiredOverrideAllUsersRecommended=为所有用户安装（推荐）(&A)
PrivilegesRequiredOverrideCurrentUser=只为我安装(&M)
PrivilegesRequiredOverrideCurrentUserRecommended=只为我安装（推荐）(&M)

ErrorCreatingDir=无法创建文件夹「%1」
ErrorTooManyFilesInDir=文件夹「%1」里的文件太多，无法再创建文件

ExitSetupTitle=退出安装
ExitSetupMessage=安装还没有完成。现在退出的话，程序不会被安装。%n%n以后可以再次运行安装程序来完成安装。%n%n要退出吗？
AboutSetupMenuItem=关于安装程序(&A)...
AboutSetupTitle=关于安装程序
AboutSetupMessage=%1 版本 %2%n%3%n%n%1 主页：%n%4
AboutSetupNote=
TranslatorNote=

ButtonBack=< 上一步(&B)
ButtonNext=下一步(&N) >
ButtonInstall=安装(&I)
ButtonOK=确定
ButtonCancel=取消
ButtonYes=是(&Y)
ButtonYesToAll=全部选是(&A)
ButtonNo=否(&N)
ButtonNoToAll=全部选否(&O)
ButtonFinish=完成(&F)
ButtonBrowse=浏览(&B)...
ButtonWizardBrowse=浏览(&R)...
ButtonNewFolder=新建文件夹(&M)

SelectLanguageTitle=选择安装语言
SelectLanguageLabel=选择安装时使用的语言。

ClickNext=点「下一步」继续，或者点「取消」退出安装。
BeveledLabel=
BrowseDialogTitle=选择文件夹
BrowseDialogLabel=在下面选择一个文件夹，然后点「确定」。
NewFolderName=新建文件夹

WelcomeLabel1=安装 [name]
WelcomeLabel2=现在把 [name/ver] 安装到你的电脑上。%n%n建议先关闭其他程序，再继续。

WizardPassword=密码
PasswordLabel1=这个安装程序有密码保护。
PasswordLabel3=请输入密码，然后点「下一步」继续。密码区分大小写。
PasswordEditLabel=密码(&P)：
IncorrectPassword=密码不正确，请重新输入。

WizardLicense=许可协议
LicenseLabel=继续之前，请阅读下面的重要信息。
LicenseLabel3=请阅读下面的许可协议。接受协议之后才能继续安装。
LicenseAccepted=我接受协议(&A)
LicenseNotAccepted=我不接受协议(&D)

WizardInfoBefore=说明
InfoBeforeLabel=继续之前，请阅读下面的重要信息。
InfoBeforeClickLabel=准备好继续安装时，点「下一步」。
WizardInfoAfter=说明
InfoAfterLabel=继续之前，请阅读下面的重要信息。
InfoAfterClickLabel=准备好继续安装时，点「下一步」。

WizardUserInfo=用户信息
UserInfoDesc=请输入你的信息。
UserInfoName=用户名(&U)：
UserInfoOrg=单位(&O)：
UserInfoSerial=序列号(&S)：
UserInfoNameRequired=必须输入用户名。

WizardSelectDir=选择安装位置
SelectDirDesc=要把 [name] 安装在哪里？
SelectDirLabel3=[name] 会安装到下面的文件夹。
SelectDirBrowseLabel=点「下一步」继续。要换一个文件夹，点「浏览」。
DiskSpaceGBLabel=至少需要 [gb] GB 的可用磁盘空间。
DiskSpaceMBLabel=至少需要 [mb] MB 的可用磁盘空间。
CannotInstallToNetworkDrive=不能安装到网络驱动器。
CannotInstallToUNCPath=不能安装到 UNC 路径。
InvalidPath=必须输入带盘符的完整路径，例如：%n%nC:\APP%n%n或者这种形式的 UNC 路径：%n%n\\server\share
InvalidDrive=所选的驱动器或 UNC 共享不存在，或者无法访问。请另选一个。
DiskSpaceWarningTitle=磁盘空间不足
DiskSpaceWarning=安装至少需要 %1 KB 的可用空间，但所选的驱动器只有 %2 KB。%n%n仍要继续吗？
DirNameTooLong=文件夹的名称或路径太长。
InvalidDirName=文件夹的名称无效。
BadDirName32=文件夹的名称不能包含下面的字符：%n%n%1
DirExistsTitle=文件夹已存在
DirExists=文件夹%n%n%1%n%n已经存在。仍要安装到这个文件夹吗？
DirDoesntExistTitle=文件夹不存在
DirDoesntExist=文件夹%n%n%1%n%n不存在。要创建它吗？

WizardSelectComponents=选择组件
SelectComponentsDesc=要安装哪些组件？
SelectComponentsLabel2=勾选要安装的组件，取消不需要的组件，然后点「下一步」继续。
FullInstallation=完整安装
CompactInstallation=精简安装
CustomInstallation=自定义安装
NoUninstallWarningTitle=组件已存在
NoUninstallWarning=你的电脑上已经装有下面的组件：%n%n%1%n%n取消勾选不会卸载它们。%n%n仍要继续吗？
ComponentSize1=%1 KB
ComponentSize2=%1 MB
ComponentsDiskSpaceGBLabel=当前的选择至少需要 [gb] GB 的磁盘空间。
ComponentsDiskSpaceMBLabel=当前的选择至少需要 [mb] MB 的磁盘空间。

WizardSelectTasks=选择附加任务
SelectTasksDesc=还要做哪些事情？
SelectTasksLabel2=选择安装 [name] 时要一起完成的附加任务，然后点「下一步」。

WizardSelectProgramGroup=选择开始菜单文件夹
SelectStartMenuFolderDesc=程序的快捷方式要放在哪里？
SelectStartMenuFolderLabel3=程序的快捷方式会放在开始菜单的下面这个文件夹里。
SelectStartMenuFolderBrowseLabel=点「下一步」继续。要换一个文件夹，点「浏览」。
MustEnterGroupName=必须输入文件夹的名称。
GroupNameTooLong=文件夹的名称或路径太长。
InvalidGroupName=文件夹的名称无效。
BadGroupName=文件夹的名称不能包含下面的字符：%n%n%1
NoProgramGroupCheck2=不创建开始菜单文件夹(&D)

WizardReady=准备安装
ReadyLabel1=可以开始安装 [name] 了。
ReadyLabel2a=点「安装」开始。要查看或更改设置，点「上一步」。
ReadyLabel2b=点「安装」开始。
ReadyMemoUserInfo=用户信息：
ReadyMemoDir=安装位置：
ReadyMemoType=安装类型：
ReadyMemoComponents=所选组件：
ReadyMemoGroup=开始菜单文件夹：
ReadyMemoTasks=附加任务：

DownloadingLabel2=正在下载文件...
ButtonStopDownload=停止下载(&S)
StopDownload=确定要停止下载吗？
ErrorDownloadAborted=下载已中止
ErrorDownloadFailed=下载失败：%1 %2
ErrorDownloadSizeFailed=获取大小失败：%1 %2
ErrorProgress=进度无效：%1 / %2
ErrorFileSize=文件大小不对：应为 %1，实际为 %2

ExtractingLabel=正在解压文件...
ButtonStopExtraction=停止解压(&S)
StopExtraction=确定要停止解压吗？
ErrorExtractionAborted=解压已中止
ErrorExtractionFailed=解压失败：%1

ArchiveIncorrectPassword=密码不正确
ArchiveIsCorrupted=压缩包已损坏
ArchiveUnsupportedFormat=不支持这种压缩格式

WizardPreparing=正在准备安装
PreparingDesc=正在准备把 [name] 安装到你的电脑上。
PreviousInstallNotCompleted=之前有一个程序的安装或卸载还没有完成，需要重新启动电脑才能完成。%n%n重新启动后，请再次运行安装程序，完成 [name] 的安装。
CannotContinue=安装无法继续。请点「取消」退出。
ApplicationsFound=下面的程序正在使用需要更新的文件。建议让安装程序自动关闭它们。
ApplicationsFound2=下面的程序正在使用需要更新的文件。建议让安装程序自动关闭它们。安装完成后，会尝试重新启动这些程序。
CloseApplications=自动关闭这些程序(&A)
DontCloseApplications=不关闭这些程序(&D)
ErrorCloseApplications=有些程序无法自动关闭。继续之前，建议先手动关闭所有正在使用这些文件的程序。
PrepareToInstallNeedsRestart=需要重新启动电脑。重新启动后，请再次运行安装程序，完成 [name] 的安装。%n%n现在重新启动吗？

WizardInstalling=正在安装
InstallingLabel=正在把 [name] 安装到你的电脑上，请稍候。

FinishedHeadingLabel=[name] 安装完成
FinishedLabelNoIcons=[name] 已经安装到你的电脑上。
FinishedLabel=[name] 已经安装到你的电脑上，可以从开始菜单里打开。
ClickFinish=点「完成」退出安装程序。
FinishedRestartLabel=要完成 [name] 的安装，需要重新启动电脑。现在重新启动吗？
FinishedRestartMessage=要完成 [name] 的安装，需要重新启动电脑。%n%n现在重新启动吗？
ShowReadmeCheck=是，查看 README 文件
YesRadio=是，现在重新启动电脑(&Y)
NoRadio=否，稍后再重新启动(&N)
RunEntryExec=运行 %1
RunEntryShellExec=查看 %1

ChangeDiskTitle=需要下一张磁盘
SelectDiskLabel2=请插入磁盘 %1，然后点「确定」。%n%n如果这张磁盘上的文件在别的文件夹里，请输入正确的路径，或者点「浏览」。
PathLabel=路径(&P)：
FileNotInDir2=在「%2」里找不到文件「%1」。请插入正确的磁盘，或者另选一个文件夹。
SelectDirectoryLabel=请指定下一张磁盘的位置。

SetupAborted=安装没有完成。%n%n请解决问题后，再次运行安装程序。
AbortRetryIgnoreSelectAction=选择操作
AbortRetryIgnoreRetry=重试(&T)
AbortRetryIgnoreIgnore=忽略错误并继续(&I)
AbortRetryIgnoreCancel=取消安装
RetryCancelSelectAction=选择操作
RetryCancelRetry=重试(&T)
RetryCancelCancel=取消

StatusClosingApplications=正在关闭程序...
StatusCreateDirs=正在创建文件夹...
StatusExtractFiles=正在解压文件...
StatusDownloadFiles=正在下载文件...
StatusCreateIcons=正在创建快捷方式...
StatusCreateIniEntries=正在创建 INI 条目...
StatusCreateRegistryEntries=正在创建注册表条目...
StatusRegisterFiles=正在注册文件...
StatusSavingUninstall=正在保存卸载信息...
StatusRunProgram=正在完成安装...
StatusRestartingApplications=正在重新启动程序...
StatusRollback=正在撤销更改...

ErrorInternal2=内部错误：%1
ErrorFunctionFailedNoCode=%1 失败
ErrorFunctionFailed=%1 失败，代码 %2
ErrorFunctionFailedWithMessage=%1 失败，代码 %2。%n%3
ErrorExecutingProgram=无法运行文件：%n%1

ErrorRegOpenKey=打开注册表项时出错：%n%1\%2
ErrorRegCreateKey=创建注册表项时出错：%n%1\%2
ErrorRegWriteKey=写入注册表项时出错：%n%1\%2

ErrorIniEntry=在文件「%1」里创建 INI 条目时出错。

FileAbortRetryIgnoreSkipNotRecommended=跳过这个文件（不推荐）(&S)
FileAbortRetryIgnoreIgnoreNotRecommended=忽略错误并继续（不推荐）(&I)
SourceIsCorrupted=源文件已损坏
SourceDoesntExist=源文件「%1」不存在
SourceVerificationFailed=源文件验证失败：%1
VerificationSignatureDoesntExist=签名文件「%1」不存在
VerificationSignatureInvalid=签名文件「%1」无效
VerificationKeyNotFound=签名文件「%1」使用了未知的密钥
VerificationFileNameIncorrect=文件名不正确
VerificationFileTagIncorrect=文件的标记不正确
VerificationFileSizeIncorrect=文件的大小不正确
VerificationFileHashIncorrect=文件的哈希值不正确
ExistingFileReadOnly2=现有的文件是只读的，无法替换。
ExistingFileReadOnlyRetry=去掉只读属性并重试(&R)
ExistingFileReadOnlyKeepExisting=保留现有的文件(&K)
ErrorReadingExistingDest=读取现有的文件时出错：
FileExistsSelectAction=选择操作
FileExists2=文件已经存在。
FileExistsOverwriteExisting=覆盖现有的文件(&O)
FileExistsKeepExisting=保留现有的文件(&K)
FileExistsOverwriteOrKeepAll=后面的冲突也这样处理(&D)
ExistingFileNewerSelectAction=选择操作
ExistingFileNewer2=现有的文件比要安装的文件更新。
ExistingFileNewerOverwriteExisting=覆盖现有的文件(&O)
ExistingFileNewerKeepExisting=保留现有的文件（推荐）(&K)
ExistingFileNewerOverwriteOrKeepAll=后面的冲突也这样处理(&D)
ErrorChangingAttr=更改现有文件的属性时出错：
ErrorCreatingTemp=在安装文件夹里创建文件时出错：
ErrorReadingSource=读取源文件时出错：
ErrorCopying=复制文件时出错：
ErrorDownloading=下载文件时出错：
ErrorExtracting=解压文件时出错：
ErrorReplacingExistingFile=替换现有的文件时出错：
ErrorRestartReplace=重新启动后替换文件失败：
ErrorRenamingTemp=重命名安装文件夹里的文件时出错：
ErrorRegisterServer=无法注册 DLL/OCX：%1
ErrorRegSvr32Failed=RegSvr32 失败，退出代码 %1
ErrorRegisterTypeLib=无法注册类型库：%1

UninstallDisplayNameMark=%1 (%2)
UninstallDisplayNameMarks=%1 (%2, %3)
UninstallDisplayNameMark32Bit=32 位
UninstallDisplayNameMark64Bit=64 位
UninstallDisplayNameMarkAllUsers=所有用户
UninstallDisplayNameMarkCurrentUser=当前用户

ErrorOpeningReadme=打开 README 文件时出错。
ErrorRestartingComputer=无法重新启动电脑，请手动重新启动。

UninstallNotFound=文件「%1」不存在，无法卸载。
UninstallOpenError=无法打开文件「%1」，无法卸载
UninstallUnsupportedVer=这个版本的卸载程序不认识卸载日志「%1」的格式，无法卸载
UninstallUnknownEntry=卸载日志里有未知的条目（%1）
ConfirmUninstall=确定要卸载 %1，并删除它的所有组件吗？
UninstallOnlyOnWin64=只能在 64 位的 Windows 上卸载。
OnlyAdminCanUninstall=只有具有管理员权限的用户才能卸载。
UninstallStatusLabel=正在从你的电脑上删除 %1，请稍候。
UninstalledAll=%1 已经从你的电脑上删除。
UninstalledMost=%1 卸载完成。%n%n有些内容无法删除，可以手动删除它们。
UninstalledAndNeedsRestart=要完成 %1 的卸载，需要重新启动电脑。%n%n现在重新启动吗？
UninstallDataCorrupted=文件「%1」已损坏，无法卸载

ConfirmDeleteSharedFileTitle=删除共享文件？
ConfirmDeleteSharedFile2=系统显示，下面的共享文件已经没有程序在使用。要删除它吗？%n%n如果还有程序在使用这个文件，删除后它们可能无法正常运行。不确定的话，选「否」。留下这个文件不会有任何害处。
SharedFileNameLabel=文件名：
SharedFileLocationLabel=位置：
WizardUninstalling=卸载状态
StatusUninstalling=正在卸载 %1...

ShutdownBlockReasonInstallingApp=正在安装 %1。
ShutdownBlockReasonUninstallingApp=正在卸载 %1。

[CustomMessages]
NameAndVersion=%1 版本 %2
AdditionalIcons=附加快捷方式：
CreateDesktopIcon=创建桌面快捷方式(&D)
CreateQuickLaunchIcon=创建快速启动栏快捷方式(&Q)
ProgramOnTheWeb=%1 网站
UninstallProgram=卸载 %1
LaunchProgram=打开 %1
AssocFileExtension=用 %1 打开 %2 文件(&A)
AssocingFileExtension=正在把 %2 文件关联到 %1...
AutoStartProgramGroupDescription=启动：
AutoStartProgram=自动启动 %1
AddonHostProgramNotFound=在你选择的文件夹里找不到 %1。%n%n仍要继续吗？
