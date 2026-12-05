package org.usagetime.client;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;

/**
 * Lets the system decide when to run {@link Sync}: every so often while the
 * phone is on an unmetered network, which is when the server can be reached.
 */
public class SyncJob extends JobService {
    /** Runs on Wi-Fi: collects and sends. */
    private static final int ON_WIFI = 1;
    /** Runs anywhere, rarely: only collects, so a long trip loses nothing. */
    private static final int ANYWHERE = 2;

    static void schedule(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);
        ComponentName service = new ComponentName(context, SyncJob.class);
        // Re-scheduling restarts a job's period, so only when it is missing.
        if (scheduler.getPendingJob(ON_WIFI) == null) {
            scheduler.schedule(new JobInfo.Builder(ON_WIFI, service)
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_UNMETERED)
                    .setPeriodic(15 * 60 * 1000L)
                    .setPersisted(true)
                    .build());
        }
        if (scheduler.getPendingJob(ANYWHERE) == null) {
            scheduler.schedule(new JobInfo.Builder(ANYWHERE, service)
                    .setPeriodic(6 * 60 * 60 * 1000L)
                    .setPersisted(true)
                    .build());
        }
    }

    @Override
    public boolean onStartJob(JobParameters params) {
        new Thread(() -> {
            Sync.run(getApplicationContext(), false);
            jobFinished(params, false);
        }, "sync").start();
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters params) {
        // Nothing to undo: an interrupted run is repeated by the next one.
        return false;
    }
}
