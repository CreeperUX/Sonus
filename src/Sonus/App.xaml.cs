using Microsoft.UI.Xaml;

namespace Sonus;

public partial class App : Application
{
    public static MainWindow? MainWindow { get; private set; }

    public App()
    {
        InitializeComponent();
        // Logged and survived: losing the window (and the music playing) is worse than one action that did not finish
        UnhandledException += (_, e) => { Log.Write($"Unhandled: {e.Exception}"); e.Handled = true; };
        // what gets past it is at least written down before the process ends (deferred UI work: UiThread)
        AppDomain.CurrentDomain.UnhandledException += (_, e) => Log.Write($"[crash] {e.ExceptionObject}");
        TaskScheduler.UnobservedTaskException += (_, e) => { Log.Write($"[background] {e.Exception}"); e.SetObserved(); };
        Core.SubsonicClient.Slow = message => Log.Write($"[server] slow: {message}");
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        Controls.Brushes.AddTo(Resources); // (in the constructor there are no resources to be had yet)
        MainWindow = new MainWindow();
        if (Testing.E2EChannel.Enabled)
        {
            Testing.E2EChannel.ShowInBackground(MainWindow);
            Testing.E2EChannel.Start(Microsoft.UI.Dispatching.DispatcherQueue.GetForCurrentThread());
        }
        else MainWindow.Activate();

        // a second start of the app arrives here (Program redirects it): bring this window forward
        var ui = Microsoft.UI.Dispatching.DispatcherQueue.GetForCurrentThread();
        Microsoft.Windows.AppLifecycle.AppInstance.GetCurrent().Activated += (_, _) => UiThread.Post(ui, "a second start", () => { if (!Testing.E2EChannel.Enabled) MainWindow?.AppWindow.Show(); MainWindow?.Activate(); });
    }
}
