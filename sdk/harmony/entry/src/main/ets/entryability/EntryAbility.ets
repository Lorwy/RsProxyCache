import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { Acceptance } from '../acceptance/Acceptance';

export default class EntryAbility extends UIAbility {
  onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    Acceptance.configure(want.parameters);
  }

  onNewWant(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    Acceptance.configure(want.parameters);
    Acceptance.restart();
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    windowStage.loadContent('pages/Index');
  }
}