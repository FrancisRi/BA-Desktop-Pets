using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace BaDesktopPets.Settings;

internal static class Program
{
    [STAThread]
    public static void Main()
    {
        WinRT.ComWrappersSupport.InitializeComWrappers();
        Application.Start(_ =>
        {
            SynchronizationContext.SetSynchronizationContext(
                new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread()));
            new SettingsApplication();
        });
    }
}
