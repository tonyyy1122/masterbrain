using System;
using System.Windows.Forms;

static class Program
{
    [STAThread]
    static int Main(string[] args)
    {
        // For testing in a VM without anyone there to press a button.
        if (args.Length > 0 && args[0] == "--check")
        {
            return new Form().Text == "" ? 0 : 1;
        }
        MessageBox.Show("Built by another computer.", "masterbrain demo");
        return 0;
    }
}
