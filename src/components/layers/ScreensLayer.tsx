import type { CatalogItem } from "../../services/catalogService";
import React, { useEffect } from "react";
import { StoreScreen } from "../screens/StoreScreen";
import { InstancesScreen } from "../screens/InstancesScreen";
import { ModrinthScreen } from "../screens/ModrinthScreen";
import { AccountsScreen } from "../screens/AccountsScreen";
import { FriendsScreen } from "../screens/FriendsScreen";
import { ServersScreen } from "../screens/ServersScreen";
import { ConsoleScreen } from "../screens/ConsoleScreen";
import { SettingsScreen } from "../screens/SettingsScreen";
import type { InstanceData, AccountData } from "../../types";

export type ScreenId =
  | "home"
  | "store"
  | "instances"
  | "modrinth"
  | "accounts"
  | "friends"
  | "servers"
  | "console"
  | "settings";

interface ScreensLayerProps {
  activeScreen: ScreenId;
  onNavigate: (screen: ScreenId) => void;
  onEquipSkin: (skinUrl: string, model: "default" | "slim", skinName?: string) => Promise<void> | void;
  onEquipCape: (capeUrl: string | null) => void;
  instances: InstanceData[];
  selectedInstanceId: string;
  onSelectInstance: (instance: InstanceData) => void;
  onCreateInstance: (instance: InstanceData) => void;
  onDeleteInstance?: (id: string) => void;
  onUpdateInstance?: (instance: InstanceData) => void;
  onLaunchInstance: (instance: InstanceData) => void;
  account: AccountData;
  accounts?: AccountData[];
  omegaAccount?: import("../../types").OmegaAccountState;
  onSelectAccount: (acc: AccountData) => void;
  onOpenOmegaLogin?: () => void;
  onUnlinkOmega?: () => void;
  onCreateOfflineAccount?: (name: string) => void;
  onDeleteAccount?: (id: string) => void;
  onLoginMicrosoft?: () => Promise<void>;
  onLoginEly?: () => Promise<void>;
  logs?: import("../screens/ConsoleScreen").LogEntry[];
  onClearLogs?: () => void;
  onDirectConnect: (serverName: string, ip: string, instanceId?: string) => void;
  isRunning: boolean;
  bgIndex: number;
  isBgAutoPlay: boolean;
  onSelectBg: (index: number) => void;
  onNextBg: () => void;
  onPrevBg: () => void;
  onToggleBgAutoPlay: () => void;
  onInstallMod: (item: CatalogItem) => Promise<boolean>;
  onInstallModpack?: (item: CatalogItem) => Promise<boolean>;
  onPushLog?: (message: string, level?: "INFO" | "WARN" | "ERROR") => void;
  onRefreshInstance?: () => void;
  topBarLayout?: import("../../constants/launcherLayout").TopBarItemId[];
  onSaveTopBarLayout?: (layout: import("../../constants/launcherLayout").TopBarItemId[]) => void;
  onResetTopBarLayout?: () => void;
  bottomBarLayout?: import("../../constants/launcherLayout").BottomBarItemId[];
  onSaveBottomBarLayout?: (layout: import("../../constants/launcherLayout").BottomBarItemId[], alignment?: import("../../constants/launcherLayout").BottomBarAlignment) => void;
  onResetBottomBarLayout?: () => void;
  bottomBarAlignment?: import("../../constants/launcherLayout").BottomBarAlignment;
  onChangeBottomBarAlignment?: (alignment: import("../../constants/launcherLayout").BottomBarAlignment) => void;
  buttonShapePreset?: import("../../constants/launcherLayout").ButtonShapePreset;
  onChangeButtonShapePreset?: (preset: import("../../constants/launcherLayout").ButtonShapePreset) => void;
  skinUrl?: string;
  capeUrl?: string | null;
  model?: "default" | "slim";
  selectedInstance?: InstanceData | null;
  gamePid?: number | null;
  gameStartTime?: number | null;
  exitStatus?: { code: number | null; crashed: boolean } | null;
  onKillMinecraft?: () => Promise<void>;
  onOpenLogsFolder?: () => Promise<void>;
  menusCustomization?: import("../../types/menuCustomization").MenusCustomizationState;
  onOpenMenuCustomizer?: (zone: import("../../types/menuCustomization").CustomizerZoneId) => void;
  onUpdateMenusCustomization?: (state: import("../../types/menuCustomization").MenusCustomizationState) => void;
  onResetZoneCustomization?: (zone: import("../../types/menuCustomization").CustomizerZoneId) => void;
}

export const ScreensLayer: React.FC<ScreensLayerProps> = React.memo(({
  activeScreen,
  onNavigate,
  onEquipSkin,
  onEquipCape,
  instances,
  selectedInstanceId,
  onSelectInstance,
  onCreateInstance,
  onDeleteInstance,
  onUpdateInstance,
  onLaunchInstance,
  account,
  accounts = [],
  omegaAccount,
  onSelectAccount,
  onOpenOmegaLogin,
  onUnlinkOmega,
  onCreateOfflineAccount,
  onDeleteAccount,
  onLoginMicrosoft,
  onLoginEly,
  logs,
  onClearLogs,
  onDirectConnect,
  isRunning,
  bgIndex,
  isBgAutoPlay,
  onSelectBg,
  onNextBg,
  onPrevBg,
  onToggleBgAutoPlay,
  onInstallMod,
  onInstallModpack,
  onPushLog,
  onRefreshInstance,
  topBarLayout,
  onSaveTopBarLayout,
  onResetTopBarLayout,
  bottomBarLayout,
  onSaveBottomBarLayout,
  onResetBottomBarLayout,
  bottomBarAlignment,
  onChangeBottomBarAlignment,
  buttonShapePreset,
  onChangeButtonShapePreset,
  skinUrl,
  capeUrl,
  model,
  selectedInstance,
  gamePid,
  gameStartTime,
  exitStatus,
  onKillMinecraft,
  onOpenLogsFolder,
  menusCustomization,
  onOpenMenuCustomizer,
  onUpdateMenusCustomization,
  onResetZoneCustomization,
}) => {
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && activeScreen !== "home") {
        onNavigate("home");
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [activeScreen, onNavigate]);

  if (activeScreen === "home") {
    return null;
  }

  return (
    <>
      {activeScreen === "store" && (
        <StoreScreen
          onBack={() => onNavigate("home")}
          onEquipSkin={onEquipSkin}
          onEquipCape={onEquipCape}
          currentSkinUrl={skinUrl}
          currentCapeUrl={capeUrl}
          skinModel={model}
          account={account}
          onLoginMicrosoft={onLoginMicrosoft}
        />
      )}

      {activeScreen === "instances" && (
        <InstancesScreen
          onBack={() => onNavigate("home")}
          instances={instances}
          selectedInstanceId={selectedInstanceId}
          onSelectInstance={onSelectInstance}
          onCreateInstance={onCreateInstance}
          onDeleteInstance={onDeleteInstance}
          onUpdateInstance={onUpdateInstance}
          onLaunchInstance={onLaunchInstance}
          onOpenCatalog={() => onNavigate("modrinth")}
        />
      )}

      {activeScreen === "modrinth" && (
        <ModrinthScreen
          onBack={() => onNavigate("home")}
          onInstallMod={onInstallMod}
          onInstallModpack={onInstallModpack}
          selectedInstance={selectedInstance || instances.find((i) => i.id === selectedInstanceId)}
          onPushLog={onPushLog}
          onRefreshInstance={onRefreshInstance}
        />
      )}

      {activeScreen === "accounts" && (
        <AccountsScreen
          onBack={() => onNavigate("home")}
          activeAccount={account}
          accounts={accounts}
          onSelectAccount={onSelectAccount}
          omegaAccount={omegaAccount}
          onOpenOmegaLogin={onOpenOmegaLogin}
          onUnlinkOmega={onUnlinkOmega}
          onCreateOfflineAccount={onCreateOfflineAccount}
          onDeleteAccount={onDeleteAccount}
          onLoginMicrosoft={onLoginMicrosoft}
          onLoginEly={onLoginEly}
        />
      )}

      {activeScreen === "friends" && (
        <FriendsScreen
          onBack={() => onNavigate("home")}
          onJoinFriend={onDirectConnect}
        />
      )}

      {activeScreen === "servers" && (
        <ServersScreen
          onBack={() => onNavigate("home")}
          onDirectConnect={onDirectConnect}
          instances={instances}
          selectedInstance={selectedInstance || instances[0] || null}
          onSelectInstance={onSelectInstance}
          isRunning={isRunning}
        />
      )}

      {activeScreen === "console" && (
        <ConsoleScreen
          onBack={() => onNavigate("home")}
          isRunning={isRunning}
          logs={logs}
          onClearLogs={onClearLogs}
          selectedInstance={selectedInstance || instances.find((i) => i.id === selectedInstanceId)}
          gamePid={gamePid}
          gameStartTime={gameStartTime}
          exitStatus={exitStatus}
          onKillMinecraft={onKillMinecraft}
          onOpenLogsFolder={onOpenLogsFolder}
        />
      )}

      {activeScreen === "settings" && (
        <SettingsScreen
          onBack={() => onNavigate("home")}
          onNavigate={onNavigate}
          bgIndex={bgIndex}
          isBgAutoPlay={isBgAutoPlay}
          onSelectBg={onSelectBg}
          onNextBg={onNextBg}
          onPrevBg={onPrevBg}
          onToggleBgAutoPlay={onToggleBgAutoPlay}
          topBarLayout={topBarLayout}
          onSaveTopBarLayout={onSaveTopBarLayout}
          onResetTopBarLayout={onResetTopBarLayout}
          bottomBarLayout={bottomBarLayout}
          onSaveBottomBarLayout={onSaveBottomBarLayout}
          onResetBottomBarLayout={onResetBottomBarLayout}
          bottomBarAlignment={bottomBarAlignment}
          onChangeBottomBarAlignment={onChangeBottomBarAlignment}
          buttonShapePreset={buttonShapePreset}
          onChangeButtonShapePreset={onChangeButtonShapePreset}
          account={account}
          skinUrl={skinUrl}
          selectedInstance={selectedInstance}
          instances={instances}
          menusCustomization={menusCustomization}
          onOpenMenuCustomizer={onOpenMenuCustomizer}
          onUpdateMenusCustomization={onUpdateMenusCustomization}
          onResetZoneCustomization={onResetZoneCustomization}
        />
      )}
    </>
  );
});
